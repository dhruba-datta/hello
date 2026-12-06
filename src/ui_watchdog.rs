//! Watches Hello's main thread from the outside. Dictation runs on its own threads, so
//! when the main thread stops answering, recording still works but nothing on screen
//! does: no indicator, no window, no notices. This notes such a stall in the log with
//! a stack sample, and when Hello hangs before its screen loop ever ran (a launch that
//! never came up) and nothing is being recorded, it starts Hello again once.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::dictation_indicator::DictationIndicatorEvent;

/// The screen loop runs about 60 times a second; this long without a turn is a stall.
const STALL: Duration = Duration::from_secs(10);
/// A launch whose screen loop has not run by now is stuck.
const STARTUP_HANG: Duration = Duration::from_secs(20);
/// At most one automatic restart in this long, so a Mac-wide problem can't cause a loop.
const RESTART_COOLDOWN: Duration = Duration::from_secs(10 * 60);
const RESTART_MARKER: &str = "last-hang-restart";

static STARTED: OnceLock<Instant> = OnceLock::new();
/// Milliseconds after `STARTED` of the screen loop's last turn, plus one (0 = never ran).
static LAST_TURN: AtomicU64 = AtomicU64::new(0);
static RECORDING: AtomicBool = AtomicBool::new(false);

fn since_start() -> Duration {
    STARTED.get_or_init(Instant::now).elapsed()
}

/// Called on every turn of the screen loop.
pub fn turn() {
    LAST_TURN.store(since_start().as_millis() as u64 + 1, Ordering::Relaxed);
}

/// Follows the dictation indicator's events to know whether a recording is on.
pub fn note_indicator_event(event: &DictationIndicatorEvent) {
    match event {
        DictationIndicatorEvent::Started => RECORDING.store(true, Ordering::Relaxed),
        DictationIndicatorEvent::Reset
        | DictationIndicatorEvent::Submitted { .. }
        | DictationIndicatorEvent::Discarded
        | DictationIndicatorEvent::Cancelled
        | DictationIndicatorEvent::Failed => RECORDING.store(false, Ordering::Relaxed),
        _ => {}
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Fine,
    /// The main thread has not answered for this long.
    Stalled(Duration),
    /// The screen loop never ran since launch, and it has been this long.
    NeverStarted(Duration),
}

fn verdict(now: Duration, last_turn_ms: u64) -> Verdict {
    if last_turn_ms == 0 {
        return if now >= STALL {
            Verdict::NeverStarted(now)
        } else {
            Verdict::Fine
        };
    }
    let waited = now.saturating_sub(Duration::from_millis(last_turn_ms - 1));
    if waited >= STALL {
        Verdict::Stalled(waited)
    } else {
        Verdict::Fine
    }
}

/// Starts watching. Call once, before the app's screen loop starts.
pub fn start() {
    since_start();
    let spawned = std::thread::Builder::new()
        .name("ui-watchdog".into())
        .spawn(watch);
    if let Err(error) = spawned {
        tracing::warn!(%error, "could not start the main thread watchdog");
    }
}

fn watch() {
    let mut stalled_since_report = false;
    let mut sampled = false;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        match verdict(since_start(), LAST_TURN.load(Ordering::Relaxed)) {
            Verdict::Fine => {
                if stalled_since_report {
                    stalled_since_report = false;
                    tracing::info!("Hello's main thread answers again");
                }
            }
            Verdict::Stalled(waited) | Verdict::NeverStarted(waited) if !stalled_since_report => {
                stalled_since_report = true;
                tracing::error!(
                    waited_s = waited.as_secs(),
                    recording = RECORDING.load(Ordering::Relaxed),
                    "Hello's main thread is not answering: the indicator and windows can't update"
                );
                if !sampled {
                    sampled = true;
                    save_stack_sample();
                }
            }
            Verdict::NeverStarted(waited)
                if waited >= STARTUP_HANG && !RECORDING.load(Ordering::Relaxed) =>
            {
                if restart_allowed() {
                    restart();
                }
            }
            _ => {}
        }
    }
}

/// Saves where every thread is right now, so the cause of a stall can be found later.
fn save_stack_sample() {
    let Ok(directory) = crate::app_paths::logs_dir() else {
        return;
    };
    let path = directory.join(format!("hang-{}.txt", unix_seconds()));
    let result = std::process::Command::new("/usr/bin/sample")
        .arg(std::process::id().to_string())
        .arg("2")
        .arg("-file")
        .arg(&path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match result {
        Ok(status) if status.success() => {
            tracing::info!(path = %path.display(), "saved a stack sample of the stall");
        }
        Ok(status) => tracing::warn!(%status, "could not sample the stall"),
        Err(error) => tracing::warn!(%error, "could not sample the stall"),
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn marker_path() -> Option<PathBuf> {
    crate::app_paths::support_dir()
        .ok()
        .map(|directory| directory.join(RESTART_MARKER))
}

fn restart_allowed() -> bool {
    let Some(path) = marker_path() else {
        return false;
    };
    let last = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok());
    cooled_down(last, unix_seconds())
}

fn cooled_down(last_restart: Option<u64>, now: u64) -> bool {
    last_restart.is_none_or(|last| now.saturating_sub(last) >= RESTART_COOLDOWN.as_secs())
}

/// The .app bundle this binary runs from, if it runs from one.
fn bundle_path(executable: &Path) -> Option<PathBuf> {
    let macos = executable.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

/// Quits this stuck copy and opens Hello again once it is gone.
fn restart() {
    let Some(bundle) = std::env::current_exe()
        .ok()
        .and_then(|executable| bundle_path(&executable))
    else {
        return;
    };
    if let Some(path) = marker_path()
        && let Err(error) = std::fs::write(&path, unix_seconds().to_string())
    {
        tracing::warn!(%error, "could not note the restart; not restarting");
        return;
    }
    // Wait for this process to end, then open the app again.
    let script = format!(
        "while /bin/kill -0 {pid} 2>/dev/null; do /bin/sleep 0.2; done; /usr/bin/open \"$0\"",
        pid = std::process::id()
    );
    let spawned = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .arg(&bundle)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Err(error) = spawned {
        tracing::error!(%error, "could not restart Hello after it hung at launch");
        return;
    }
    tracing::error!("Hello hung while starting; starting it again");
    // Give the log writer a moment, then leave without touching the stuck main thread.
    std::thread::sleep(Duration::from_millis(500));
    // SAFETY: ends the process at once; nothing is recording (checked by the caller).
    unsafe { libc::_exit(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_screen_loop_is_fine() {
        let now = Duration::from_secs(100);
        assert_eq!(verdict(now, 99_000 + 1), Verdict::Fine);
        assert_eq!(verdict(Duration::from_secs(5), 0), Verdict::Fine);
    }

    #[test]
    fn a_long_gap_is_a_stall() {
        let now = Duration::from_secs(100);
        assert_eq!(
            verdict(now, 80_000 + 1),
            Verdict::Stalled(Duration::from_secs(20))
        );
    }

    #[test]
    fn a_loop_that_never_ran_is_a_hung_launch() {
        assert_eq!(
            verdict(Duration::from_secs(25), 0),
            Verdict::NeverStarted(Duration::from_secs(25))
        );
    }

    #[test]
    fn recording_follows_the_indicator() {
        note_indicator_event(&DictationIndicatorEvent::Started);
        assert!(RECORDING.load(Ordering::Relaxed));
        note_indicator_event(&DictationIndicatorEvent::Meter {
            average: 0.1,
            peak: 0.2,
        });
        assert!(RECORDING.load(Ordering::Relaxed));
        note_indicator_event(&DictationIndicatorEvent::Submitted { job_id: 1 });
        assert!(!RECORDING.load(Ordering::Relaxed));
    }

    #[test]
    fn restarts_at_most_once_in_ten_minutes() {
        assert!(cooled_down(None, 1_000));
        assert!(!cooled_down(Some(1_000), 1_000 + 60));
        assert!(cooled_down(Some(1_000), 1_000 + 600));
    }

    #[test]
    fn finds_the_app_bundle() {
        assert_eq!(
            bundle_path(Path::new("/Applications/Hello.app/Contents/MacOS/Hello")),
            Some(PathBuf::from("/Applications/Hello.app"))
        );
        assert_eq!(bundle_path(Path::new("/usr/local/bin/voice-control")), None);
    }
}
