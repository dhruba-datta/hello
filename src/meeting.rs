use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use color_eyre::eyre::{Result, WrapErr, eyre};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use screencapturekit::prelude::*;
use screencapturekit::stream::delegate_trait::ErrorHandler;
use serde::{Deserialize, Serialize};

use crate::dictation::resample_for_parakeet;
use crate::events::now_ms;
use crate::transcription::Transcriber;

const SAMPLE_RATE: u32 = 16_000;
/// Meeting audio is transcribed in chunks of 20 to 30 seconds, each ending at its quietest
/// moment, so a sentence is rarely cut in two (a cut word comes out garbled).
const CHUNK_MIN_SAMPLES: usize = SAMPLE_RATE as usize * 20;
const CHUNK_MAX_SAMPLES: usize = SAMPLE_RATE as usize * 30;
const TRANSCRIPT_TURN_GAP_MS: u64 = 3_000;

#[path = "meeting_live.rs"]
mod live;
pub use live::TranscriptReader;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MeetingRequest {
    Start,
    Stop,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MeetingManifest {
    pub schema_version: u8,
    pub id: String,
    pub title: String,
    pub status: MeetingStatus,
    pub created_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub system: TrackManifest,
    pub microphone: TrackManifest,
    #[serde(default)]
    pub live_dropped_packets: u64,
    #[serde(default)]
    pub live_transcription_error: Option<String>,
    pub error: Option<String>,
    /// Set once the recorded audio was removed under the retention setting.
    #[serde(default)]
    pub audio_removed: bool,
    /// Where the meeting happened (details.json), filled in when listed.
    #[serde(skip)]
    pub details: Option<crate::meeting_context::MeetingDetails>,
    /// The other people, told apart by voice (speakers.json).
    #[serde(skip)]
    pub speakers: Option<crate::speakers::SpeakerTable>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingStatus {
    Starting,
    Recording,
    Transcribing,
    Complete,
    Interrupted,
    Failed,
}

impl MeetingStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Starting | Self::Recording | Self::Transcribing)
    }
}

pub fn active(meetings: &[MeetingManifest]) -> Option<&MeetingManifest> {
    meetings.iter().find(|meeting| meeting.status.is_active())
}

pub fn active_or_latest(meetings: &[MeetingManifest]) -> Option<&MeetingManifest> {
    active(meetings).or_else(|| meetings.first())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct TrackManifest {
    pub file: String,
    pub sample_rate: Option<u32>,
    pub first_pts_us: Option<i64>,
    pub last_pts_us: Option<i64>,
    pub first_arrival_us: Option<u64>,
    pub samples: u64,
    pub dropped_packets: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct TranscriptEntry {
    pub source: MeetingSource,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    /// Which of the other people spoke, numbered from 1 (see speakers.json).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TranscriptPublication {
    Live,
    Final,
}

pub struct CompletedTranscript {
    pub publication: TranscriptPublication,
    pub entries: Vec<TranscriptEntry>,
}

pub fn coalesce_transcript(
    entries: impl IntoIterator<Item = TranscriptEntry>,
) -> Vec<TranscriptEntry> {
    let mut turns: Vec<TranscriptEntry> = Vec::new();
    for entry in entries {
        if let Some(turn) = turns.last_mut()
            && turn.source == entry.source
            && turn.speaker == entry.speaker
            && entry.start_ms.saturating_sub(turn.end_ms) <= TRANSCRIPT_TURN_GAP_MS
        {
            if !turn.text.ends_with(char::is_whitespace) {
                turn.text.push(' ');
            }
            turn.text.push_str(entry.text.trim());
            turn.end_ms = turn.end_ms.max(entry.end_ms);
        } else {
            turns.push(entry);
        }
    }
    turns
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingSource {
    System,
    Microphone,
}

impl MeetingSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "Computer",
            Self::Microphone => "You",
        }
    }
}

struct AudioPacket {
    source: MeetingSource,
    pts_us: Option<i64>,
    arrival_us: u64,
    sample_rate: u32,
    samples: Vec<f32>,
}

#[derive(Default)]
struct CaptureStats {
    system: TrackManifest,
    microphone: TrackManifest,
    /// Why writing the audio stopped before the meeting ended (a full disk).
    error: Option<String>,
}

struct ActiveMeeting {
    _file: File,
}

impl ActiveMeeting {
    fn acquire(directory: &Path) -> Result<Self> {
        let path = directory.join("active.lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)?;
        set_owner_only(&path, false)?;
        fs2::FileExt::lock_exclusive(&file)?;
        Ok(Self { _file: file })
    }
}

pub fn root() -> Result<PathBuf> {
    if let Some(root) = PREVIEW_ROOT.get() {
        return Ok(root.clone());
    }
    Ok(crate::app_paths::support_dir()?.join("meetings"))
}

static PREVIEW_ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Points the Notetaker at sample meetings, for UI previews only.
pub fn use_preview_root(root: PathBuf) {
    let _ = PREVIEW_ROOT.set(root);
}

/// What the meeting detector already knows about the call being recorded.
#[derive(Clone, Debug, Default)]
pub struct DetailsHint {
    /// The call app's canonical bundle id.
    pub app: Option<&'static str>,
    pub platform: Option<String>,
}

/// Keeps details.json current while a meeting records: the title can change
/// once a call starts, and the calendar event may only match later.
struct DetailsWatcher {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    directory: PathBuf,
}

impl DetailsWatcher {
    const REFRESH: Duration = Duration::from_secs(30);

    fn start(directory: PathBuf, hint: DetailsHint) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker_dir = directory.clone();
        let thread = thread::Builder::new()
            .name("meeting-details".into())
            .spawn(move || {
                let mut details = crate::meeting_context::MeetingDetails::default();
                let mut round = 0_u32;
                while !worker_stop.load(Ordering::Relaxed) {
                    // Browser tabs are read through AppleScript; do it sparingly.
                    let found = crate::meeting_context::gather(
                        hint.app,
                        hint.platform.as_deref(),
                        round % 4 == 0,
                    );
                    if round == 0 {
                        tracing::info!(?found, "meeting details");
                    }
                    details.merge(found);
                    if let Err(error) = details.write(&worker_dir) {
                        tracing::warn!(%error, "could not save meeting details");
                    }
                    round += 1;
                    let started = Instant::now();
                    while started.elapsed() < Self::REFRESH && !worker_stop.load(Ordering::Relaxed)
                    {
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            })
            .ok();
        Self {
            stop,
            thread,
            directory,
        }
    }

    fn finish(&mut self) -> Option<crate::meeting_context::MeetingDetails> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        crate::meeting_context::MeetingDetails::read(&self.directory)
    }
}

impl Drop for DetailsWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn record(
    title: Option<String>,
    hint: DetailsHint,
    shutdown: &AtomicBool,
    project_root: &Path,
    started_sender: Option<SyncSender<()>>,
) -> Result<MeetingManifest> {
    let (_, transcription_selection) = crate::app_settings::transcription_selection();
    let transcription_model = crate::transcription_models::validate(&transcription_selection)?;
    if !crate::transcription_models::is_installed(
        transcription_model,
        &transcription_selection.language,
    ) {
        return Err(eyre!("{} is not installed", transcription_model.name));
    }
    let created_at_ms = now_ms();
    let id = format!("{created_at_ms}-{}", std::process::id());
    let meeting_dir = root()?.join(&id);
    fs::create_dir_all(&meeting_dir).wrap_err("could not create meeting directory")?;
    set_owner_only(&meeting_dir, true)?;
    let _active = ActiveMeeting::acquire(&meeting_dir)?;

    let mut manifest = MeetingManifest {
        schema_version: 1,
        id,
        title: title.unwrap_or_else(|| UNTITLED.into()),
        status: MeetingStatus::Starting,
        created_at_ms,
        ended_at_ms: None,
        duration_ms: None,
        system: TrackManifest {
            file: "system.wav".into(),
            ..TrackManifest::default()
        },
        microphone: TrackManifest {
            file: "microphone.wav".into(),
            ..TrackManifest::default()
        },
        live_dropped_packets: 0,
        live_transcription_error: None,
        error: None,
        audio_removed: false,
        details: None,
        speakers: None,
    };
    write_manifest(&meeting_dir, &manifest)?;
    let mut details_watcher = DetailsWatcher::start(meeting_dir.clone(), hint);

    let result = (|| -> Result<MeetingManifest> {
        if shutdown.load(Ordering::Relaxed) {
            return Err(eyre!("meeting recording stopped before capture started"));
        }
        let content = SCShareableContent::get().wrap_err("could not enumerate screen content")?;
        let display = content
            .displays()
            .into_iter()
            .next()
            .ok_or_else(|| eyre!("no display is available for system audio capture"))?;
        let filter = SCContentFilter::create()
            .with_display(&display)
            .with_excluding_windows(&[])
            .build()
            .wrap_err("could not build meeting capture filter")?;
        let config = SCStreamConfiguration::new()
            .with_width(2)
            .with_height(2)
            .with_captures_audio(true)
            .with_captures_microphone(true)
            .wrap_err("could not enable meeting microphone capture")?
            .with_excludes_current_process_audio(true)
            .with_sample_rate(SAMPLE_RATE as i32)
            .with_channel_count(1);
        let (sender, receiver) = mpsc::sync_channel::<AudioPacket>(128);
        let (live_sender, live_receiver) = mpsc::sync_channel(live::QUEUE_CAPACITY);
        let system_drops = Arc::new(AtomicU64::new(0));
        let microphone_drops = Arc::new(AtomicU64::new(0));
        let live_drops = Arc::new(AtomicU64::new(0));
        let manifest_live_drops = live_drops.clone();
        let live_worker_dir = meeting_dir.clone();
        let live_worker_root = project_root.to_path_buf();
        let live_worker_drops = live_drops.clone();
        let live_worker = thread::spawn(move || {
            let result = live::transcribe(
                &live_worker_root,
                &live_worker_dir,
                live_receiver,
                &live_worker_drops,
            );
            if let Err(error) = &result {
                live::persist_error(&live_worker_dir, error);
            }
            result
        });
        let writer_dir = meeting_dir.clone();
        let writer = thread::spawn(move || {
            write_tracks(&writer_dir, receiver, Some(live_sender), &live_drops)
        });
        let stream_error = Arc::new(Mutex::new(None::<String>));
        let delegate_error = stream_error.clone();
        let cleanup_failed_setup =
            |stream: Option<SCStream>,
             sender: SyncSender<AudioPacket>,
             writer: thread::JoinHandle<Result<CaptureStats>>,
             live_worker: thread::JoinHandle<Result<()>>| {
                drop(stream);
                drop(sender);
                if let Err(cleanup_error) = join_capture_workers(writer, live_worker) {
                    tracing::error!(%cleanup_error, "could not finalize failed meeting setup");
                }
            };
        let mut stream = match SCStream::new_with_delegate(
            &filter,
            &config,
            ErrorHandler::new(move |error| {
                *delegate_error
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(error.to_string());
            }),
        ) {
            Ok(stream) => stream,
            Err(error) => {
                cleanup_failed_setup(None, sender, writer, live_worker);
                return Err(eyre!(error).wrap_err("could not create meeting capture stream"));
            }
        };
        let capture_clock = Instant::now();
        let sleep_prevention = crate::recording_environment::prevent_sleep();
        let start_result = (|| -> Result<()> {
            add_audio_handler(
                &mut stream,
                sender.clone(),
                MeetingSource::System,
                system_drops.clone(),
                SCStreamOutputType::Audio,
                capture_clock,
            )?;
            add_audio_handler(
                &mut stream,
                sender.clone(),
                MeetingSource::Microphone,
                microphone_drops.clone(),
                SCStreamOutputType::Microphone,
                capture_clock,
            )?;
            if shutdown.load(Ordering::Relaxed) {
                return Err(eyre!("meeting recording stopped before capture started"));
            }
            stream
                .start_capture()
                .wrap_err("could not start meeting capture")
        })();
        if let Err(error) = start_result {
            cleanup_failed_setup(Some(stream), sender, writer, live_worker);
            return Err(error);
        }
        manifest.status = MeetingStatus::Recording;
        if let Err(error) = write_manifest(&meeting_dir, &manifest) {
            if let Err(stop_error) = stream.stop_capture() {
                tracing::error!(%stop_error, "could not stop meeting capture after manifest failure");
            }
            cleanup_failed_setup(Some(stream), sender, writer, live_worker);
            return Err(error);
        }
        if let Some(started_sender) = started_sender {
            let _ = started_sender.send(());
        }

        let started = Instant::now();
        println!("Recording '{}' (Ctrl-C to stop)", manifest.title);
        while !shutdown.load(Ordering::Relaxed)
            && stream_error
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .is_none()
            && !writer.is_finished()
        {
            thread::sleep(Duration::from_millis(100));
        }
        let stop_result = stream.stop_capture();
        drop(stream);
        drop(sender);
        drop(sleep_prevention);

        manifest.ended_at_ms = Some(now_ms());
        manifest.duration_ms = Some(started.elapsed().as_millis() as u64);
        let capture_error = stream_error
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        let mut stats = match join_audio_writer(writer) {
            Ok(stats) => stats,
            Err(error) => {
                let _ = finish_live_worker(live_worker);
                return Err(error);
            }
        };
        stats.system.dropped_packets = system_drops.load(Ordering::Relaxed);
        stats.microphone.dropped_packets = microphone_drops.load(Ordering::Relaxed);
        manifest.system = stats.system;
        manifest.microphone = stats.microphone;
        manifest.live_dropped_packets = manifest_live_drops.load(Ordering::Relaxed);
        // A recording that broke off is still worth its transcript, up to that moment.
        let broke_off = capture_error.or(stats.error).or_else(|| {
            stop_result
                .err()
                .map(|error| format!("could not stop meeting capture: {error}"))
        });
        if let Some(error) = &broke_off {
            tracing::warn!(%error, "the meeting recording broke off");
            // Nothing worth a transcript: macOS refused the capture, or it never really began.
            if started.elapsed() < SHORTEST_BROKEN_MEETING
                || manifest.system.samples + manifest.microphone.samples == 0
            {
                let _ = finish_live_worker(live_worker);
                write_manifest(&meeting_dir, &manifest)?;
                return Err(eyre!("meeting capture stopped unexpectedly: {error}"));
            }
        }
        manifest.status = MeetingStatus::Transcribing;
        let transition_result = write_manifest(&meeting_dir, &manifest);
        manifest.live_transcription_error = finish_live_worker(live_worker);
        transition_result?;
        if let Some(title) = details_watcher.finish().and_then(|details| details.title) {
            manifest.title = title;
        }
        write_manifest(&meeting_dir, &manifest)?;

        write_transcript(&meeting_dir, &mut manifest, &transcription_selection)?;
        if broke_off.is_some() {
            crate::notice::show_important(
                crate::desktop_ui::Glyph::Mic,
                "The meeting recording stopped early",
                "The transcript goes up to that moment",
            );
        }
        println!("Saved meeting {}", meeting_dir.display());
        Ok(manifest)
    })();
    if let Err(error) = &result {
        persist_meeting_failure(&meeting_dir, error);
    }
    result
}

/// Transcribes the recorded tracks and marks the meeting complete, or failed.
fn write_transcript(
    directory: &Path,
    manifest: &mut MeetingManifest,
    selection: &crate::transcription_models::TranscriptionSelection,
) -> Result<()> {
    match transcribe(directory, manifest, selection) {
        Ok(()) => {
            manifest.status = MeetingStatus::Complete;
            manifest.error = None;
        }
        Err(error) => {
            manifest.status = MeetingStatus::Failed;
            manifest.error = Some(error.to_string());
            write_manifest(directory, manifest)?;
            return Err(error);
        }
    }
    write_manifest(directory, manifest)?;
    if crate::app_settings::meeting_audio_retention()
        == crate::app_settings::MeetingAudioRetention::None
    {
        remove_audio(directory, manifest)?;
    }
    Ok(())
}

/// Whether a meeting without a transcript still has audio to make one from.
pub fn can_transcribe_again(manifest: &MeetingManifest) -> bool {
    const EMPTY_TRACK_BYTES: u64 = 1_024;
    matches!(
        manifest.status,
        MeetingStatus::Failed | MeetingStatus::Interrupted
    ) && !manifest.audio_removed
        && root().is_ok_and(|root| {
            [&manifest.system.file, &manifest.microphone.file]
                .iter()
                .any(|file| {
                    fs::metadata(root.join(&manifest.id).join(file))
                        .is_ok_and(|track| track.len() > EMPTY_TRACK_BYTES)
                })
        })
}

/// Makes the transcript of a meeting that failed or was cut off, from its saved audio.
pub fn transcribe_again(id: &str) -> Result<()> {
    let directory = root()?.join(id);
    if meeting_is_active(&directory) != Some(false) {
        return Err(eyre!("this meeting is still being recorded or written"));
    }
    let _active = ActiveMeeting::acquire(&directory)?;
    let (_, selection) = crate::app_settings::transcription_selection();
    let mut manifest = read_manifest(&directory)?;
    for file in [&manifest.system.file, &manifest.microphone.file] {
        if !directory.join(file).exists() {
            create_empty_track(directory.join(file))?;
        }
    }
    manifest.status = MeetingStatus::Transcribing;
    manifest.error = None;
    write_manifest(&directory, &manifest)?;
    write_transcript(&directory, &mut manifest, &selection)
}

fn join_capture_workers(
    writer: thread::JoinHandle<Result<CaptureStats>>,
    live_worker: thread::JoinHandle<Result<()>>,
) -> Result<CaptureStats> {
    let stats = join_audio_writer(writer);
    let _ = finish_live_worker(live_worker);
    stats
}

fn join_audio_writer(writer: thread::JoinHandle<Result<CaptureStats>>) -> Result<CaptureStats> {
    writer
        .join()
        .map_err(|_| eyre!("meeting audio writer panicked"))
        .and_then(|result| result)
}

fn finish_live_worker(live_worker: thread::JoinHandle<Result<()>>) -> Option<String> {
    match live_worker.join() {
        Ok(Ok(())) => None,
        Ok(Err(error)) => {
            tracing::warn!(%error, "live meeting transcription stopped");
            Some(error.to_string())
        }
        Err(_) => {
            tracing::warn!("live meeting transcription panicked");
            Some("live meeting transcription panicked".into())
        }
    }
}

fn stamp_ended(manifest: &mut MeetingManifest, ended_at_ms: u64) {
    manifest.ended_at_ms.get_or_insert(ended_at_ms);
    manifest
        .duration_ms
        .get_or_insert(ended_at_ms.saturating_sub(manifest.created_at_ms));
}

const PERMISSION_FAILURE: &str = "macOS did not let Hello hear system audio.";

/// Whether a stored failure text is the permission refusal from [`describe_failure`].
pub fn is_permission_failure(error: &str) -> bool {
    error.starts_with(PERMISSION_FAILURE)
}

/// The whole error chain, with a plain explanation in front when macOS refused the
/// system audio capture. The permission switch can show "on" while the stored entry still
/// belongs to an older signature of Hello; the Allow button clears it and asks again.
pub fn describe_failure(chain: &str) -> String {
    let refused = chain.contains("could not enumerate screen content")
        || chain.contains("ScreenCaptureKit")
        || chain.contains("could not start meeting capture");
    if refused {
        format!(
            "{PERMISSION_FAILURE} Click Allow below, turn on Hello in the Screen & System Audio \
             Recording list that opens, and let macOS reopen Hello. ({chain})"
        )
    } else {
        chain.to_string()
    }
}

fn persist_meeting_failure(directory: &Path, error: &color_eyre::Report) {
    let result = (|| -> Result<()> {
        let mut manifest = read_manifest(directory)?;
        if manifest.status != MeetingStatus::Complete {
            manifest.status = MeetingStatus::Failed;
            stamp_ended(&mut manifest, now_ms());
            manifest.error = Some(describe_failure(&format!("{error:#}")));
            write_manifest(directory, &manifest)?;
        }
        Ok(())
    })();
    if let Err(persist_error) = result {
        tracing::error!(%persist_error, %error, "could not persist meeting failure");
    }
}

fn add_audio_handler(
    stream: &mut SCStream,
    sender: SyncSender<AudioPacket>,
    source: MeetingSource,
    drops: Arc<AtomicU64>,
    output_type: SCStreamOutputType,
    capture_clock: Instant,
) -> Result<()> {
    let reported_format_error = AtomicBool::new(false);
    let registered = stream.add_output_handler(
        move |sample: CMSampleBuffer, _| {
            let pts = sample.presentation_timestamp();
            let pts_us = media_time_us(pts);
            let Some(format) = sample.format_description() else {
                drops.fetch_add(1, Ordering::Relaxed);
                return;
            };
            let Some(sample_rate) = format.audio_sample_rate().map(|rate| rate.round() as u32)
            else {
                drops.fetch_add(1, Ordering::Relaxed);
                return;
            };
            let Some(samples) = decode_audio(&sample) else {
                if !reported_format_error.swap(true, Ordering::Relaxed) {
                    let buffers = sample.audio_buffer_list();
                    tracing::error!(
                        ?source,
                        sample_rate = ?format.audio_sample_rate(),
                        channels = ?format.audio_channel_count(),
                        bits = ?format.audio_bits_per_channel(),
                        bytes_per_frame = ?format.audio_bytes_per_frame(),
                        flags = ?format.audio_format_flags(),
                        sample_count = sample.num_samples(),
                        buffers = buffers.as_ref().ok().map(|buffers| buffers.num_buffers()),
                        buffer_bytes = ?buffers.as_ref().ok().map(|buffers| buffers.iter().map(|buffer| buffer.data_byte_size()).collect::<Vec<_>>()),
                        buffer_channels = ?buffers.as_ref().ok().map(|buffers| buffers.iter().map(|buffer| buffer.number_channels).collect::<Vec<_>>()),
                        "unsupported meeting audio format"
                    );
                }
                drops.fetch_add(1, Ordering::Relaxed);
                return;
            };
            let packet = AudioPacket {
                source,
                pts_us,
                arrival_us: capture_clock.elapsed().as_micros() as u64,
                sample_rate,
                samples,
            };
            if matches!(sender.try_send(packet), Err(TrySendError::Full(_))) {
                drops.fetch_add(1, Ordering::Relaxed);
            }
        },
        output_type,
    );
    registered
        .map(|_| ())
        .map_err(|error| eyre!("ScreenCaptureKit rejected {output_type} output: {error}"))
}

fn media_time_us(time: CMTime) -> Option<i64> {
    if !time.is_valid()
        || time.is_indefinite()
        || time.is_positive_infinity()
        || time.is_negative_infinity()
    {
        return None;
    }
    let microseconds = time.as_seconds()? * 1_000_000.0;
    microseconds
        .is_finite()
        .then(|| microseconds.round() as i64)
}

fn decode_audio(sample: &CMSampleBuffer) -> Option<Vec<f32>> {
    let format = sample.format_description()?;
    if format.audio_is_big_endian() {
        return None;
    }
    let channels = format.audio_channel_count()? as usize;
    let bytes_per_frame = format.audio_bytes_per_frame()? as usize;
    let bytes_per_sample = bytes_per_frame.checked_div(channels)?;
    let bits_per_channel = format.audio_bits_per_channel()?;
    let flags = format.audio_format_flags()?;
    let frames = usize::try_from(sample.num_samples()).ok()?;
    let buffers = sample.audio_buffer_list().ok()?;
    if buffers.num_buffers() == channels && channels > 1 {
        let channel_samples: Vec<Vec<f32>> = buffers
            .iter()
            .map(|buffer| {
                decode_samples(
                    buffer.data(),
                    frames,
                    bytes_per_sample,
                    bits_per_channel,
                    flags,
                )
            })
            .collect::<Option<_>>()?;
        return Some(
            (0..frames)
                .map(|frame| {
                    channel_samples
                        .iter()
                        .map(|samples| samples[frame])
                        .sum::<f32>()
                        / channels as f32
                })
                .collect(),
        );
    }
    let buffer = buffers.get(0)?;
    let available_channels = usize::try_from(buffer.number_channels).ok()?.max(1);
    let samples = decode_samples(
        buffer.data(),
        frames.checked_mul(available_channels)?,
        bytes_per_sample,
        bits_per_channel,
        flags,
    )?;
    Some(
        samples
            .chunks_exact(available_channels)
            .map(|frame| frame.iter().sum::<f32>() / available_channels as f32)
            .collect(),
    )
}

fn decode_samples(
    bytes: &[u8],
    samples: usize,
    bytes_per_sample: usize,
    bits_per_channel: u32,
    flags: u32,
) -> Option<Vec<f32>> {
    let required = samples.checked_mul(bytes_per_sample)?;
    if bytes.len() < required {
        return None;
    }
    let is_float = flags & 1 != 0;
    let is_signed_integer = flags & 4 != 0;
    bytes[..required]
        .chunks_exact(bytes_per_sample)
        .map(
            |sample| match (is_float, is_signed_integer, bytes_per_sample) {
                (true, _, 4) => Some(f32::from_le_bytes(sample.try_into().ok()?)),
                (_, true, 2) => {
                    Some(f32::from(i16::from_le_bytes(sample.try_into().ok()?)) / 32_768.0)
                }
                (_, true, 3) => {
                    let raw = i32::from_le_bytes([
                        sample[0],
                        sample[1],
                        sample[2],
                        if sample[2] & 0x80 == 0 { 0 } else { 0xff },
                    ]);
                    Some(raw as f32 / 8_388_608.0)
                }
                (_, true, 4) if bits_per_channel <= 32 => {
                    Some(i32::from_le_bytes(sample.try_into().ok()?) as f32 / 2_147_483_648.0)
                }
                _ => None,
            },
        )
        .collect()
}

fn write_tracks(
    directory: &Path,
    receiver: Receiver<AudioPacket>,
    mut live_sender: Option<SyncSender<AudioPacket>>,
    live_drops: &AtomicU64,
) -> Result<CaptureStats> {
    let mut system = None;
    let mut microphone = None;
    let mut stats = CaptureStats::default();
    stats.system.file = "system.wav".into();
    stats.microphone.file = "microphone.wav".into();
    while let Ok(packet) = receiver.recv() {
        let (writer, track) = match packet.source {
            MeetingSource::System => (&mut system, &mut stats.system),
            MeetingSource::Microphone => (&mut microphone, &mut stats.microphone),
        };
        if let Err(error) = write_packet(directory, &packet, writer, track) {
            // Ends the recording; what was written so far is transcribed.
            stats.error = Some(format!("could not save the audio: {error:#}"));
            break;
        }
        if let Some(sender) = &live_sender {
            match sender.try_send(packet) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    live_drops.fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => live_sender = None,
            }
        }
    }
    for (file, writer) in [("system.wav", system), ("microphone.wav", microphone)] {
        if let Err(error) = finalize_track(directory.join(file), writer) {
            stats
                .error
                .get_or_insert_with(|| format!("could not finish {file}: {error:#}"));
        }
    }
    Ok(stats)
}

/// Adds one packet to its track. A microphone that changes its rate in the middle of a
/// call (other headphones) is brought to the rate the track began with.
fn write_packet(
    directory: &Path,
    packet: &AudioPacket,
    writer: &mut Option<WavWriter<BufWriter<File>>>,
    track: &mut TrackManifest,
) -> Result<()> {
    /// A track is readable up to its last save, also after a crash.
    const SAVE_EVERY_SECONDS: u64 = 10;
    let rate = *track.sample_rate.get_or_insert(packet.sample_rate);
    let writer = match writer {
        Some(writer) => writer,
        None => {
            let path = directory.join(&track.file);
            let created = WavWriter::create(
                &path,
                WavSpec {
                    channels: 1,
                    sample_rate: rate,
                    bits_per_sample: 32,
                    sample_format: SampleFormat::Float,
                },
            )?;
            set_owner_only(&path, false)?;
            writer.insert(created)
        }
    };
    if let Some(pts_us) = packet.pts_us {
        track.first_pts_us.get_or_insert(pts_us);
        track.last_pts_us = Some(pts_us);
    }
    track.first_arrival_us.get_or_insert(packet.arrival_us);
    let samples = at_rate(&packet.samples, packet.sample_rate, rate);
    for &sample in samples.iter() {
        writer.write_sample(sample)?;
    }
    let block = u64::from(rate.max(1)) * SAVE_EVERY_SECONDS;
    let saved = track.samples / block;
    track.samples += samples.len() as u64;
    if track.samples / block > saved {
        writer.flush()?;
    }
    Ok(())
}

fn at_rate(samples: &[f32], from: u32, to: u32) -> std::borrow::Cow<'_, [f32]> {
    if from == to || from == 0 || samples.is_empty() {
        return std::borrow::Cow::Borrowed(samples);
    }
    let step = f64::from(from) / f64::from(to);
    let length = (samples.len() as f64 / step).round() as usize;
    let last = samples.len() - 1;
    std::borrow::Cow::Owned(
        (0..length)
            .map(|index| {
                let position = index as f64 * step;
                let before = (position as usize).min(last);
                let after = (before + 1).min(last);
                let share = (position - before as f64).clamp(0.0, 1.0) as f32;
                samples[before] * (1.0 - share) + samples[after] * share
            })
            .collect(),
    )
}

fn finalize_track(path: PathBuf, writer: Option<WavWriter<BufWriter<File>>>) -> Result<()> {
    if let Some(writer) = writer {
        writer.finalize()?;
        File::open(path)?.sync_all()?;
        Ok(())
    } else {
        create_empty_track(path)
    }
}

fn create_empty_track(path: PathBuf) -> Result<()> {
    WavWriter::create(
        &path,
        WavSpec {
            channels: 1,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        },
    )?
    .finalize()?;
    set_owner_only(&path, false)?;
    File::open(path)?.sync_all()?;
    Ok(())
}

fn transcribe(
    directory: &Path,
    manifest: &MeetingManifest,
    selection: &crate::transcription_models::TranscriptionSelection,
) -> Result<()> {
    let origin = [
        manifest.system.first_arrival_us,
        manifest.microphone.first_arrival_us,
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(0);
    let mut model = Transcriber::load_selection(selection)?;
    let mut second = SecondLanguageTrack::load();
    let mut transcript = Vec::new();
    let system_offset_us = manifest.system.first_arrival_us.unwrap_or(origin) - origin;
    let microphone_offset_us = manifest.microphone.first_arrival_us.unwrap_or(origin) - origin;
    let (system_samples, system_rate) = read_track(&directory.join(&manifest.system.file))?;
    let (mut microphone_samples, microphone_rate) =
        read_track(&directory.join(&manifest.microphone.file))?;
    // The microphone also hears the call through the speakers; silence those parts so
    // the call isn't credited to the user.
    let silenced_ms = crate::meeting_echo::silence_echo(
        &mut microphone_samples,
        microphone_rate,
        &system_samples,
        system_rate,
        (microphone_offset_us as i64 - system_offset_us as i64) / 1_000,
    );
    if silenced_ms > 0 {
        tracing::info!(silenced_ms, "silenced call audio heard by the microphone");
    }
    transcribe_track(
        &mut model,
        &mut second,
        &system_samples,
        system_rate,
        MeetingSource::System,
        system_offset_us,
        &mut transcript,
    )?;
    drop(system_samples);
    transcribe_track(
        &mut model,
        &mut second,
        &microphone_samples,
        microphone_rate,
        MeetingSource::Microphone,
        microphone_offset_us,
        &mut transcript,
    )?;
    transcript.sort_by_key(|entry| entry.start_ms);
    let echoes = drop_echo(&mut transcript);
    if echoes > 0 {
        tracing::info!(echoes, "dropped microphone lines that repeated the call");
    }
    let system_offset_ms = (manifest.system.first_arrival_us.unwrap_or(origin) - origin) / 1_000;
    let mut speakers = identify_speakers(
        &directory.join(&manifest.system.file),
        system_offset_ms,
        &mut transcript,
    );
    let details = crate::meeting_context::MeetingDetails::read(directory);
    if let Some(table) = &mut speakers {
        let people = details
            .as_ref()
            .map_or(0, |details| details.participants.len());
        let folded = crate::speakers::fold_small_voices(table, &mut transcript, people);
        if folded > 0 {
            tracing::info!(
                folded,
                people,
                voices = table.speakers.len(),
                "folded small voices into the speakers they belong to"
            );
        }
    }
    if let Some(table) = &mut speakers
        && let Some(details) = &details
        && crate::speakers::name_from_call(table, &details.participants)
    {
        tracing::info!("named the only other speaker from the call window");
    }
    if let Some(table) = &speakers
        && let Err(error) = table.write(directory)
    {
        tracing::warn!(%error, "could not save meeting speakers");
    }
    let you = details.and_then(|details| details.you);

    let ndjson_temporary = directory.join("transcript.ndjson.tmp");
    let markdown_temporary = directory.join("transcript.md.tmp");
    let mut ndjson = BufWriter::new(File::create(&ndjson_temporary)?);
    let mut markdown = BufWriter::new(File::create(&markdown_temporary)?);
    set_owner_only(&ndjson_temporary, false)?;
    set_owner_only(&markdown_temporary, false)?;
    writeln!(markdown, "# {}\n", manifest.title)?;
    for entry in &transcript {
        serde_json::to_writer(&mut ndjson, entry)?;
        ndjson.write_all(b"\n")?;
        writeln!(
            markdown,
            "{}",
            markdown_line(entry, speakers.as_ref(), you.as_deref())
        )?;
    }
    ndjson.flush()?;
    markdown.flush()?;
    ndjson.get_ref().sync_all()?;
    markdown.get_ref().sync_all()?;
    sync_directory(directory)?;
    fs::rename(&ndjson_temporary, directory.join("transcript.ndjson"))?;
    fs::rename(&markdown_temporary, directory.join("transcript.md"))?;
    sync_directory(directory)?;
    Ok(())
}

/// Tells the other people apart by voice. Skipped (None) when the speaker
/// model is not downloaded or the call audio cannot be read.
fn identify_speakers(
    system_track: &Path,
    offset_ms: u64,
    transcript: &mut [TranscriptEntry],
) -> Option<crate::speakers::SpeakerTable> {
    if !crate::speakers::is_installed()
        || !transcript
            .iter()
            .any(|entry| entry.source == MeetingSource::System)
    {
        return None;
    }
    let samples = (|| -> Result<Vec<f32>> {
        let mut reader = WavReader::open(system_track)?;
        let rate = reader.spec().sample_rate;
        let samples: Vec<f32> = reader.samples::<f32>().collect::<Result<_, _>>()?;
        Ok(resample_for_parakeet(&samples, rate))
    })();
    let result =
        samples.and_then(|samples| crate::speakers::diarize(&samples, offset_ms, transcript));
    match result {
        Ok(table) => {
            tracing::info!(
                speakers = table.speakers.len(),
                "identified meeting speakers"
            );
            Some(table)
        }
        Err(error) => {
            tracing::warn!(%error, "could not tell meeting speakers apart");
            None
        }
    }
}

/// The name shown for whoever said `entry`.
pub fn speaker_name(
    entry: &TranscriptEntry,
    speakers: Option<&crate::speakers::SpeakerTable>,
    you: Option<&str>,
) -> String {
    match entry.source {
        MeetingSource::Microphone => you.unwrap_or("You").to_string(),
        MeetingSource::System => entry
            .speaker
            .and_then(|id| speakers.and_then(|table| table.label(id)))
            .unwrap_or_else(|| "Others".into()),
    }
}

/// The second dictation language applied to meeting audio, chunk by chunk.
struct SecondLanguageTrack {
    model: Transcriber,
    language: String,
    /// "Always second language": every chunk uses the second model.
    always: bool,
    /// Picks the model for each chunk. Without it the main model goes first and the
    /// second one only gets chunks the main model heard nothing in.
    detector: Option<crate::parakeet::LanguageDetector>,
}

/// Chunks quieter than this are near-silence; language guesses on them are noise.
const DETECTION_RMS_FLOOR: f32 = 0.004;

impl SecondLanguageTrack {
    /// Meetings check every chunk even when dictation is set to "Always main language":
    /// that setting is about the person dictating, while a call can be in either language
    /// (a Bangla call went through the English model alone and came back empty).
    fn load() -> Option<Self> {
        use crate::app_settings::LanguageRouting;
        let second = crate::app_settings::second_language()?;
        let definition = crate::transcription_models::definition(second.selection.model);
        if !crate::transcription_models::is_installed(definition, &second.selection.language) {
            return None;
        }
        let always = second.routing == LanguageRouting::Second;
        let detector = if always {
            None
        } else {
            crate::parakeet::LanguageDetector::load()
                .inspect_err(
                    |error| tracing::warn!(%error, "meeting language detection unavailable"),
                )
                .ok()
        };
        match Transcriber::load_selection(&second.selection) {
            Ok(model) => Some(Self {
                model,
                language: second.selection.language,
                always,
                detector,
            }),
            Err(error) => {
                tracing::warn!(%error, "meeting second-language model unavailable");
                None
            }
        }
    }

    /// Which stretches of a chunk are in the second language, found piece by piece (1.5 to
    /// 3 seconds, cut at pauses) the way dictation's Auto-detect does. A call that mixes
    /// Bangla and English in one sentence needs this: a whole chunk sent to one model left
    /// the other language as nonsense. None without a detector or with "always second".
    fn spans(&mut self, chunk: &[f32]) -> Option<Vec<crate::parakeet::LanguageSpan>> {
        if self.always {
            return None;
        }
        let detector = self.detector.as_mut()?;
        let pieces = crate::parakeet::language_pieces(chunk);
        let guesses: Vec<Option<bool>> = pieces
            .iter()
            .map(|(start, end)| {
                let piece = &chunk[*start..*end];
                if end - start < crate::parakeet::PIECE_DETECTABLE_SAMPLES
                    || !has_speech_energy(piece)
                {
                    return None;
                }
                match detector.detect(piece) {
                    Ok(language) => language
                        .map(|language| crate::parakeet::belongs_to(&language, &self.language)),
                    Err(error) => {
                        tracing::warn!(%error, "meeting language detection failed");
                        None
                    }
                }
            })
            .collect();
        Some(merge_short_spans(
            crate::parakeet::language_spans(&pieces, &guesses, false),
            SHORTEST_SPAN_SAMPLES,
        ))
    }

    /// Whether this chunk should go to the second-language model.
    fn claims(&mut self, chunk: &[f32]) -> bool {
        if self.always {
            return true;
        }
        let Some(detector) = &mut self.detector else {
            return false;
        };
        if !has_speech_energy(chunk) {
            return false;
        }
        match detector.detect(chunk) {
            Ok(Some(language)) => crate::parakeet::belongs_to(&language, &self.language),
            Ok(None) => false,
            Err(error) => {
                tracing::warn!(%error, "meeting language detection failed");
                false
            }
        }
    }
}

fn has_speech_energy(chunk: &[f32]) -> bool {
    let energy = (chunk.iter().map(|sample| sample * sample).sum::<f32>()
        / chunk.len().max(1) as f32)
        .sqrt();
    energy >= DETECTION_RMS_FLOOR
}

/// Brings a quiet chunk up to a normal level. Some calls leave the microphone very low
/// (a Bangla call peaked at -38 dBFS), below the speech floor, so the speaker's own lines
/// were skipped. Chunks without a clear voice peak are left alone, so silence isn't boosted.
fn level_chunk(chunk: &[f32]) -> std::borrow::Cow<'_, [f32]> {
    const TARGET_PEAK: f32 = 0.5;
    const QUIETEST_VOICE_PEAK: f32 = 0.004; // -48 dBFS
    const MAX_GAIN: f32 = 40.0; // 32 dB
    let peak = chunk
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    if peak >= TARGET_PEAK || peak < QUIETEST_VOICE_PEAK {
        return std::borrow::Cow::Borrowed(chunk);
    }
    let gain = (TARGET_PEAK / peak).min(MAX_GAIN);
    std::borrow::Cow::Owned(chunk.iter().map(|sample| sample * gain).collect())
}

fn heard_nothing(result: &crate::transcription::Transcript) -> bool {
    result
        .segments
        .iter()
        .all(|segment| segment.text.trim().is_empty())
        && result.text.trim().is_empty()
}

/// Removes a finished meeting's audio tracks, keeping its transcript and notes.
fn remove_audio(directory: &Path, manifest: &mut MeetingManifest) -> Result<()> {
    for file in [&manifest.system.file, &manifest.microphone.file] {
        match fs::remove_file(directory.join(file)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    manifest.audio_removed = true;
    write_manifest(directory, manifest)
}

/// A recording that breaks off sooner than this counts as failed.
const SHORTEST_BROKEN_MEETING: Duration = Duration::from_secs(5);
const UNWRITTEN_AUDIO_KEPT_MS: u64 = 7 * 24 * 60 * 60 * 1_000;

/// Applies the audio retention setting to finished meetings. Transcripts and
/// notes are always kept; only the recorded audio ages out.
pub fn prune_audio(retention: crate::app_settings::MeetingAudioRetention) -> Result<usize> {
    let Some(max_age_ms) = retention.max_age_ms() else {
        return Ok(0);
    };
    let now = now_ms();
    let mut removed = 0;
    for mut manifest in list()? {
        if manifest.audio_removed || manifest.status.is_active() {
            continue;
        }
        let ended = manifest.ended_at_ms.unwrap_or(manifest.created_at_ms);
        // Without a transcript, the audio stays at least a week, to transcribe it again.
        let max_age_ms = if can_transcribe_again(&manifest) {
            max_age_ms.max(UNWRITTEN_AUDIO_KEPT_MS)
        } else {
            max_age_ms
        };
        let directory = root()?.join(&manifest.id);
        // It may be transcribed again right now.
        if now.saturating_sub(ended) >= max_age_ms && meeting_is_active(&directory) == Some(false) {
            remove_audio(&directory, &mut manifest)?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// The free-form notes a person wrote for a meeting.
/// Moves a finished meeting's folder (audio, transcript, notes) to the Trash.
pub fn trash(id: &str) -> Result<()> {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::NSString;
    if id.is_empty() || id.contains('/') || id.contains("..") {
        return Err(eyre!("invalid meeting id"));
    }
    let directory = root()?.join(id);
    if meeting_is_active(&directory) == Some(true) {
        return Err(eyre!("stop the recording before deleting it"));
    }
    let path = NSString::from_str(&directory.to_string_lossy());
    let manager_class =
        AnyClass::get(c"NSFileManager").ok_or_else(|| eyre!("NSFileManager is unavailable"))?;
    let url_class = AnyClass::get(c"NSURL").ok_or_else(|| eyre!("NSURL is unavailable"))?;
    let moved: Bool = unsafe {
        let manager: *mut AnyObject = msg_send![manager_class, defaultManager];
        let url: *mut AnyObject = msg_send![url_class, fileURLWithPath: &*path];
        msg_send![
            manager,
            trashItemAtURL: url,
            resultingItemURL: std::ptr::null_mut::<*mut AnyObject>(),
            error: std::ptr::null_mut::<*mut AnyObject>()
        ]
    };
    if moved.as_bool() {
        Ok(())
    } else {
        Err(eyre!("could not move the meeting to the Trash"))
    }
}

/// Gives a finished meeting a new title (for example the one its summary suggests).
pub fn rename(id: &str, title: &str) -> Result<()> {
    let title = title.trim();
    if title.is_empty() {
        return Ok(());
    }
    let directory = root()?.join(id);
    let mut manifest = read_manifest(&directory)?;
    manifest.title = title.to_string();
    write_manifest(&directory, &manifest)
}

/// The title a meeting gets when nothing better is known.
pub const UNTITLED: &str = "Untitled meeting";

/// Whether a title is one Hello made up ("Meeting", "Zoom meeting", "FaceTime call"), not
/// one from the calendar or the owner, so the summary's title may replace it.
pub fn has_default_title(title: &str) -> bool {
    let title = title.trim();
    if title.is_empty() || title == UNTITLED {
        return true;
    }
    use crate::meeting_detection::MeetingSource::*;
    [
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
    ]
    .iter()
    .map(|source| source.label())
    .any(|label| {
        title == label
            || title
                .strip_prefix(label)
                .is_some_and(|rest| matches!(rest, " meeting" | " call"))
    })
}

/// Words of a transcript line, for comparing what two tracks heard.
fn heard_words(text: &str) -> Vec<String> {
    text.split(|c: char| !crate::corrections::is_word_char(c))
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Two recognitions of the same spoken word. The call and its echo are recognised apart,
/// and Bangla spellings drift between them ("অথনিক" / "অধেনি"), so a near spelling counts.
fn sounds_alike(heard: &str, said: &str) -> bool {
    let length = heard.chars().count().max(said.chars().count());
    length >= 3 && crate::dictionary::edit_distance(heard, said) * 3 <= length
}

/// Drops microphone lines that are only the call coming out of the speakers: the
/// microphone hears them again, so without this every sentence shows twice. A line counts
/// as an echo when it overlaps call audio in time and most of its words were said there.
fn drop_echo(transcript: &mut Vec<TranscriptEntry>) -> usize {
    const SLACK_MS: u64 = 2_000;
    let system: Vec<(u64, u64, std::collections::HashSet<String>)> = transcript
        .iter()
        .filter(|entry| entry.source == MeetingSource::System)
        .map(|entry| {
            (
                entry.start_ms,
                entry.end_ms,
                heard_words(&entry.text).into_iter().collect(),
            )
        })
        .collect();
    if system.is_empty() {
        return 0;
    }
    let before = transcript.len();
    transcript.retain(|entry| {
        if entry.source != MeetingSource::Microphone {
            return true;
        }
        let words = heard_words(&entry.text);
        if words.len() < 3 {
            return true;
        }
        let nearby: Vec<_> = system
            .iter()
            .filter(|(start, end, _)| {
                *start < entry.end_ms + SLACK_MS && entry.start_ms < end + SLACK_MS
            })
            .collect();
        let heard_on_call = words
            .iter()
            .filter(|word| {
                nearby.iter().any(|(_, _, said)| {
                    said.contains(*word) || said.iter().any(|said| sounds_alike(word, said))
                })
            })
            .count();
        // Keep the line unless at least 70% of it was said on the call.
        heard_on_call * 10 < words.len() * 7
    });
    before - transcript.len()
}

pub fn read_notes(id: &str) -> String {
    root()
        .and_then(|root| Ok(fs::read_to_string(root.join(id).join("notes.md"))?))
        .unwrap_or_default()
}

pub fn write_notes(id: &str, text: &str) -> Result<()> {
    let directory = root()?.join(id);
    let temporary = directory.join("notes.md.tmp");
    fs::write(&temporary, text)?;
    set_owner_only(&temporary, false)?;
    fs::rename(temporary, directory.join("notes.md"))?;
    Ok(())
}

/// A recorded track's samples and sample rate.
fn read_track(path: &Path) -> Result<(Vec<f32>, u32)> {
    let mut reader =
        WavReader::open(path).wrap_err_with(|| format!("could not read {}", path.display()))?;
    let rate = reader.spec().sample_rate;
    let samples = reader.samples::<f32>().collect::<Result<_, _>>()?;
    Ok((samples, rate))
}

fn transcribe_track(
    model: &mut Transcriber,
    second: &mut Option<SecondLanguageTrack>,
    source_samples: &[f32],
    source_rate: u32,
    source: MeetingSource,
    source_offset_us: u64,
    transcript: &mut Vec<TranscriptEntry>,
) -> Result<()> {
    let samples = resample_for_parakeet(source_samples, source_rate);
    let source_offset_ms = source_offset_us / 1_000;
    let to_ms = |samples: usize| samples as u64 * 1_000 / u64::from(SAMPLE_RATE);
    for (chunk_index, (chunk_start, chunk_end)) in meeting_chunks(&samples).into_iter().enumerate()
    {
        let chunk = &*level_chunk(&samples[chunk_start..chunk_end]);
        let chunk_start_ms = to_ms(chunk_start) + source_offset_ms;
        // Each stretch in one language goes to that language's model.
        let spans = match second.as_mut().and_then(|second| second.spans(chunk)) {
            Some(spans) if spans.len() > 1 => spans,
            Some(spans) => vec![crate::parakeet::LanguageSpan {
                start: 0,
                end: chunk.len(),
                second: spans.first().is_some_and(|span| span.second),
            }],
            None => {
                let use_second = second.as_mut().is_some_and(|second| second.claims(chunk));
                vec![crate::parakeet::LanguageSpan {
                    start: 0,
                    end: chunk.len(),
                    second: use_second,
                }]
            }
        };
        if spans.len() > 1 {
            tracing::info!(
                chunk_index,
                ?source,
                spans = spans.len(),
                "meeting chunk switches language"
            );
        }
        for span in spans {
            let piece = &chunk[span.start..span.end];
            if too_short_for_a_word(piece) {
                continue;
            }
            let result = transcribe_piece(model, second, piece, span.second, chunk_index, source)?;
            let piece_start_ms = chunk_start_ms + to_ms(span.start);
            let piece_ms = to_ms(piece.len());
            if !result.segments.is_empty() {
                transcript.extend(result.segments.into_iter().filter_map(|segment| {
                    let text = segment.text.trim().to_string();
                    let start_ms = (segment.start_ms.max(0) as u64).min(piece_ms);
                    let end_ms = (segment.end_ms.max(0) as u64).min(piece_ms);
                    (!text.is_empty() && end_ms > start_ms).then(|| TranscriptEntry {
                        speaker: None,
                        source,
                        start_ms: piece_start_ms + start_ms,
                        end_ms: piece_start_ms + end_ms,
                        text,
                    })
                }));
            } else if !result.text.trim().is_empty() {
                transcript.push(TranscriptEntry {
                    speaker: None,
                    source,
                    start_ms: piece_start_ms,
                    end_ms: piece_start_ms + piece_ms,
                    text: result.text.trim().to_string(),
                });
            }
        }
    }
    Ok(())
}

/// Language stretches shorter than this join a neighbour. Whisper works on 30-second
/// windows, so a one-second stretch costs as much as a long one, and a word or two of the
/// other language reads fine from the neighbour's model.
const SHORTEST_SPAN_SAMPLES: usize = SAMPLE_RATE as usize * 3;

/// Joins each stretch shorter than `shortest` into its longer neighbour, shortest first,
/// then joins neighbours left in the same language.
fn merge_short_spans(
    mut spans: Vec<crate::parakeet::LanguageSpan>,
    shortest: usize,
) -> Vec<crate::parakeet::LanguageSpan> {
    let length = |span: &crate::parakeet::LanguageSpan| span.end - span.start;
    while spans.len() > 1 {
        let Some(index) = (0..spans.len())
            .filter(|index| length(&spans[*index]) < shortest)
            .min_by_key(|index| length(&spans[*index]))
        else {
            break;
        };
        let into_previous = match (index.checked_sub(1), spans.get(index + 1)) {
            (Some(previous), Some(next)) => length(&spans[previous]) >= length(next),
            (Some(_), None) => true,
            _ => false,
        };
        let span = spans.remove(index);
        if into_previous {
            spans[index - 1].end = span.end;
        } else {
            spans[index].start = span.start;
        }
        let mut joined: Vec<crate::parakeet::LanguageSpan> = Vec::with_capacity(spans.len());
        for span in spans {
            match joined.last_mut() {
                Some(last) if last.second == span.second => last.end = span.end,
                _ => joined.push(span),
            }
        }
        spans = joined;
    }
    spans
}

/// A stretch too short to hold a word (under a quarter second).
fn too_short_for_a_word(piece: &[f32]) -> bool {
    piece.len() < SAMPLE_RATE as usize / 4
}

/// Transcribes one stretch with the chosen model. A stretch with speech that the model
/// heard nothing in gets the other model: the detector can be wrong, and the English
/// model returns nothing for Bangla speech.
fn transcribe_piece(
    model: &mut Transcriber,
    second: &mut Option<SecondLanguageTrack>,
    piece: &[f32],
    use_second: bool,
    chunk_index: usize,
    source: MeetingSource,
) -> Result<crate::transcription::Transcript> {
    let result = match second {
        Some(second) if use_second => second.model.transcribe_segments(piece.to_vec())?,
        _ => model.transcribe_segments(piece.to_vec())?,
    };
    if heard_nothing(&result) && has_speech_energy(piece) {
        let retry = match second {
            Some(second) if !use_second => Some(second.model.transcribe_segments(piece.to_vec())?),
            Some(_) => Some(model.transcribe_segments(piece.to_vec())?),
            None => None,
        };
        if let Some(retry) = retry.filter(|retry| !heard_nothing(retry)) {
            tracing::info!(
                chunk_index,
                ?source,
                "meeting chunk heard by the other language model"
            );
            return Ok(retry);
        }
    }
    Ok(result)
}

/// Splits a track into chunks of 20 to 30 seconds, each ending at the quietest half
/// second in its last ten seconds.
fn meeting_chunks(samples: &[f32]) -> Vec<(usize, usize)> {
    const WINDOW: usize = SAMPLE_RATE as usize / 2;
    const STEP: usize = SAMPLE_RATE as usize / 20;
    let mut chunks = Vec::new();
    let mut start = 0;
    while samples.len() - start > CHUNK_MAX_SAMPLES {
        let first = start + CHUNK_MIN_SAMPLES;
        let last = start + CHUNK_MAX_SAMPLES - WINDOW;
        let quietest = (first..=last).step_by(STEP).min_by(|left, right| {
            let energy = |at: usize| {
                samples[at..at + WINDOW]
                    .iter()
                    .map(|sample| sample * sample)
                    .sum::<f32>()
            };
            energy(*left).total_cmp(&energy(*right))
        });
        let cut = quietest.map_or(start + CHUNK_MAX_SAMPLES, |at| at + WINDOW / 2);
        chunks.push((start, cut));
        start = cut;
    }
    if start < samples.len() {
        chunks.push((start, samples.len()));
    }
    chunks
}

pub fn list() -> Result<Vec<MeetingManifest>> {
    let root = root()?;
    let mut meetings = Vec::new();
    for entry in match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(meetings),
        Err(error) => return Err(error.into()),
    } {
        let directory = entry?.path();
        let path = directory.join("manifest.json");
        if let Ok(data) = fs::read(&path)
            && let Ok(mut manifest) = serde_json::from_slice::<MeetingManifest>(&data)
        {
            manifest.title = crate::meeting_context::without_direction_marks(&manifest.title);
            manifest.details = crate::meeting_context::MeetingDetails::read(&directory);
            manifest.speakers = crate::speakers::SpeakerTable::read(&directory);
            if manifest.status.is_active()
                && let Some(title) = manifest
                    .details
                    .as_ref()
                    .and_then(|details| details.title.clone())
            {
                manifest.title = title;
            }
            manifest.live_transcription_error =
                fs::read_to_string(directory.join("transcript.live.error.txt"))
                    .ok()
                    .map(|error| error.trim().to_string());
            let process_is_active = meeting_is_active(&directory);
            if process_is_active == Some(false) {
                if let Err(error) = recover_final_publication(&directory) {
                    tracing::warn!(%error, meeting = manifest.id, "could not recover final transcript publication");
                }
                let recovered =
                    recovered_status(manifest.status, false, final_transcript_exists(&directory));
                if recovered != manifest.status {
                    manifest.status = recovered;
                    let created_at_ms = manifest.created_at_ms;
                    match recovered {
                        MeetingStatus::Complete => manifest.error = None,
                        MeetingStatus::Interrupted => {
                            let ended = last_written_ms(&directory).unwrap_or_else(now_ms);
                            stamp_ended(&mut manifest, ended.max(created_at_ms));
                        }
                        MeetingStatus::Starting
                        | MeetingStatus::Recording
                        | MeetingStatus::Transcribing
                        | MeetingStatus::Failed => {}
                    }
                    if let Err(error) = write_manifest(&directory, &manifest) {
                        tracing::warn!(%error, meeting = manifest.id, "could not persist recovered meeting status");
                    }
                }
            }
            meetings.push(manifest);
        }
    }
    meetings.sort_by_key(|meeting| std::cmp::Reverse(meeting.created_at_ms));
    Ok(meetings)
}

/// When a meeting's recording was last added to: the end of one cut off by a crash.
fn last_written_ms(directory: &Path) -> Option<u64> {
    ["system.wav", "microphone.wav", "transcript.live.ndjson"]
        .iter()
        .filter_map(|file| {
            let written = fs::metadata(directory.join(file)).ok()?.modified().ok()?;
            let since = written.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(since.as_millis() as u64)
        })
        .max()
}

fn meeting_is_active(directory: &Path) -> Option<bool> {
    let file = match OpenOptions::new()
        .read(true)
        .write(true)
        .open(directory.join("active.lock"))
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(false),
        Err(error) => {
            tracing::warn!(%error, directory = %directory.display(), "could not open meeting lock");
            return None;
        }
    };
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => {
            let _ = fs2::FileExt::unlock(&file);
            Some(false)
        }
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Some(true),
        Err(error) => {
            tracing::warn!(%error, directory = %directory.display(), "could not inspect meeting lock");
            None
        }
    }
}

fn recovered_status(
    status: MeetingStatus,
    process_is_active: bool,
    final_transcript_exists: bool,
) -> MeetingStatus {
    match (status, process_is_active, final_transcript_exists) {
        (
            MeetingStatus::Transcribing | MeetingStatus::Interrupted | MeetingStatus::Failed,
            false,
            true,
        ) => MeetingStatus::Complete,
        (MeetingStatus::Complete, false, false) => MeetingStatus::Interrupted,
        (
            MeetingStatus::Starting | MeetingStatus::Recording | MeetingStatus::Transcribing,
            false,
            _,
        ) => MeetingStatus::Interrupted,
        _ => status,
    }
}

/// The meeting transcript as Markdown, final if available, else the live draft.
pub fn show(id: &str) -> Result<String> {
    let directory = root()?.join(id);
    let path = directory.join("transcript.md");
    recover_final_publication(&directory)?;
    if final_transcript_exists(&directory) {
        return fs::read_to_string(&path)
            .wrap_err_with(|| format!("could not read {}", path.display()));
    }
    let manifest = read_manifest(&directory)?;
    let mut markdown = format!("# {}\n\n", manifest.title);
    for entry in transcript_entries_in(&directory)? {
        markdown.push_str(&markdown_line(&entry, None, None));
        markdown.push('\n');
    }
    Ok(markdown)
}

fn markdown_line(
    entry: &TranscriptEntry,
    speakers: Option<&crate::speakers::SpeakerTable>,
    you: Option<&str>,
) -> String {
    format!(
        "**{} {}**  {}",
        format_duration(entry.start_ms),
        speaker_name(entry, speakers, you),
        entry.text
    )
}

/// Callers recover the final publication first; `show` does so before its
/// `final_transcript_exists` check.
fn transcript_entries_in(directory: &Path) -> Result<Vec<TranscriptEntry>> {
    let final_path = directory.join("transcript.ndjson");
    if final_transcript_exists(directory) {
        return read_ndjson(&final_path);
    }
    let live_path = directory.join("transcript.live.ndjson");
    if !live_path.exists() {
        return Ok(Vec::new());
    }
    live::read_snapshot(&live_path)
}

pub fn completed_transcript(
    id: &str,
    publication: Option<TranscriptPublication>,
) -> Result<CompletedTranscript> {
    let directory = root()?.join(id);
    recover_final_publication(&directory)?;
    let final_path = directory.join("transcript.ndjson");
    let live_path = directory.join("transcript.live.ndjson");
    let publication = publication.unwrap_or_else(|| {
        if final_transcript_exists(&directory) {
            TranscriptPublication::Final
        } else {
            TranscriptPublication::Live
        }
    });
    let entries = match publication {
        TranscriptPublication::Final => read_ndjson(&final_path)?,
        TranscriptPublication::Live if live_path.exists() => {
            let mut entries = live::read_completed_snapshot(&live_path)?;
            if final_transcript_exists(&directory) {
                supplement_live_transcript(&mut entries, read_ndjson(&final_path)?);
            }
            entries
        }
        TranscriptPublication::Live => Vec::new(),
    };
    Ok(CompletedTranscript {
        publication,
        entries,
    })
}

fn supplement_live_transcript(
    live_entries: &mut Vec<TranscriptEntry>,
    final_entries: Vec<TranscriptEntry>,
) {
    let supplements = final_entries
        .into_iter()
        .filter(|final_entry| {
            !live_entries.iter().any(|live_entry| {
                live_entry.source == final_entry.source
                    && live_entry.start_ms < final_entry.end_ms
                    && final_entry.start_ms < live_entry.end_ms
            })
        })
        .collect::<Vec<_>>();
    live_entries.extend(supplements);
    live_entries.sort_by_key(|entry| entry.start_ms);
}

fn read_ndjson<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Vec<T>> {
    let contents = fs::read(path).wrap_err_with(|| format!("could not read {}", path.display()))?;
    let complete = contents
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(&[][..], |newline| &contents[..newline]);
    complete
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).map_err(Into::into))
        .collect()
}

fn final_transcript_exists(directory: &Path) -> bool {
    directory.join("transcript.ndjson").exists() && directory.join("transcript.md").exists()
}

fn recover_final_publication(directory: &Path) -> Result<()> {
    if meeting_is_active(directory) != Some(false) {
        return Ok(());
    }
    let ndjson = directory.join("transcript.ndjson");
    let markdown = directory.join("transcript.md");
    let markdown_temporary = directory.join("transcript.md.tmp");
    if ndjson.exists() && !markdown.exists() && markdown_temporary.exists() {
        fs::rename(markdown_temporary, markdown)?;
        sync_directory(directory)?;
    }
    Ok(())
}

fn read_manifest(directory: &Path) -> Result<MeetingManifest> {
    let path = directory.join("manifest.json");
    let data = fs::read(&path).wrap_err_with(|| format!("could not read {}", path.display()))?;
    serde_json::from_slice(&data).wrap_err("could not decode meeting manifest")
}

fn write_manifest(directory: &Path, manifest: &MeetingManifest) -> Result<()> {
    let temporary = directory.join("manifest.json.tmp");
    let final_path = directory.join("manifest.json");
    let mut file = BufWriter::new(File::create(&temporary)?);
    set_owner_only(&temporary, false)?;
    serde_json::to_writer_pretty(&mut file, manifest)?;
    file.write_all(b"\n")?;
    file.flush()?;
    file.get_ref().sync_all()?;
    fs::rename(&temporary, &final_path)?;
    sync_directory(directory)
}

fn sync_directory(directory: &Path) -> Result<()> {
    File::open(directory)?.sync_all()?;
    Ok(())
}

pub fn format_duration(milliseconds: u64) -> String {
    let total_seconds = milliseconds / 1_000;
    format!("{:02}:{:02}", total_seconds / 60, total_seconds % 60)
}

fn set_owner_only(path: &Path, directory: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(
        path,
        fs::Permissions::from_mode(if directory { 0o700 } else { 0o600 }),
    )?;
    Ok(())
}

/// A new meeting was asked for while the last one is still being written.
pub(crate) fn explain_not_recording_yet() {
    crate::notice::show_important(
        crate::desktop_ui::Glyph::Clock,
        "This meeting isn't being recorded yet",
        "Hello is finishing the last one. Start again in a moment",
    );
}

#[cfg(test)]
#[path = "meeting_tests.rs"]
mod tests;
