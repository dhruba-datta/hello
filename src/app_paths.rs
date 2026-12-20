use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use color_eyre::eyre::{Result, eyre};
use tracing_subscriber::fmt::writer::MakeWriterExt;

pub fn support_dir() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("HELLO_APPLICATION_SUPPORT_DIR") {
        return Ok(path.into());
    }
    Ok(dirs::data_dir()
        .ok_or_else(|| eyre!("application data directory is unavailable"))?
        .join("voice-control"))
}

pub fn logs_dir() -> Result<PathBuf> {
    Ok(support_dir()?.join("logs"))
}

/// Writes a whole file so that a crash or a power cut leaves either the old file or the
/// new one, never half of it.
pub fn write_whole(path: &std::path::Path, contents: &[u8]) -> Result<()> {
    use std::io::Write;
    // Two saves at the same moment each need their own temporary file.
    static SAVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        SAVES.fetch_add(1, Ordering::Relaxed)
    ));
    let temporary = path.with_file_name(name);
    let mut file = fs::File::create(&temporary)?;
    file.write_all(contents)?;
    file.sync_all()?;
    fs::rename(temporary, path)?;
    Ok(())
}

/// Keeps a copy of a file Hello can't read, as "<name>.corrupt", because the next save
/// replaces the file itself.
pub fn keep_broken_copy(path: &std::path::Path) {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".corrupt");
    let copy = path.with_file_name(name);
    match fs::copy(path, &copy) {
        Ok(_) => tracing::warn!(copy = %copy.display(), "kept a copy of a file Hello can't read"),
        Err(error) => tracing::warn!(%error, "could not keep a copy of a broken file"),
    }
}

/// `process.log` is cut to its last `PROCESS_LOG_KEPT` bytes once it passes the limit.
const PROCESS_LOG_LIMIT: u64 = 5 * 1024 * 1024;
const PROCESS_LOG_KEPT: u64 = 1024 * 1024;

/// Keeps only the last `kept` bytes, from a line start, of a log larger than `limit`.
/// The file itself stays, so a running Hello keeps appending to it.
fn trim_log(path: &std::path::Path, limit: u64, kept: u64) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let length = file.metadata()?.len();
    if length <= limit {
        return Ok(());
    }
    file.seek(SeekFrom::Start(length.saturating_sub(kept)))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    let start = tail
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1);
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&tail[start..])?;
    Ok(())
}

/// Called once at launch by the app itself, not by its helper commands, so two processes
/// never cut the log at the same time.
pub fn trim_process_log() -> Result<()> {
    trim_log(
        &logs_dir()?.join("process.log"),
        PROCESS_LOG_LIMIT,
        PROCESS_LOG_KEPT,
    )
}

/// Creates the logs directory, appends process diagnostics to `process.log`
/// alongside stderr, installs the global tracing subscriber, and routes Ctrl-C
/// to `shutdown`. Returns the logs directory.
pub fn init_process_logging(shutdown: &'static AtomicBool) -> Result<PathBuf> {
    let log_dir = logs_dir()?;
    fs::create_dir_all(&log_dir)?;
    let process_log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join("process.log"))?;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("voice_control=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr.and(Mutex::new(process_log)))
        .init();
    ctrlc::set_handler(|| shutdown.store(true, Ordering::Relaxed))?;
    Ok(log_dir)
}

#[cfg(target_os = "macos")]
pub fn local_api_discovery_file() -> Result<PathBuf> {
    Ok(support_dir()?.join("local-api.json"))
}

#[cfg(target_os = "macos")]
pub fn personal_commands_status_file() -> Result<PathBuf> {
    Ok(support_dir()?.join("personal-commands.json"))
}

#[cfg(target_os = "macos")]
pub fn personal_commands_workspace() -> Result<PathBuf> {
    Ok(dirs::home_dir()
        .ok_or_else(|| eyre!("home directory is unavailable"))?
        .join(".config/hello"))
}

#[cfg(target_os = "macos")]
pub fn personal_commands_sdk() -> Result<PathBuf> {
    let executable = std::env::current_exe()?;
    if let Some(contents) = executable.parent().and_then(|path| path.parent()) {
        let bundled = contents.join("Resources/commands-sdk");
        if bundled.join("dist/bin.js").is_file() {
            return Ok(bundled);
        }
    }
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("sdk/commands");
    if source.join("dist/bin.js").is_file() {
        Ok(source)
    } else {
        Err(eyre!("personal command SDK resources were not found"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_replaced_whole_and_broken_ones_are_kept() {
        let path = std::env::temp_dir().join(format!("hello-whole-{}.json", std::process::id()));
        fs::write(&path, "{broken").unwrap();
        keep_broken_copy(&path);
        write_whole(&path, b"{}").unwrap();
        let copy = path.with_extension("json.corrupt");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
        assert_eq!(fs::read_to_string(&copy).unwrap(), "{broken");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let left = fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|entry| {
                let entry = entry.file_name().to_string_lossy().into_owned();
                entry.starts_with(&name) && entry.ends_with(".tmp")
            })
            .count();
        assert_eq!(left, 0);
        fs::remove_file(path).unwrap();
        fs::remove_file(copy).unwrap();
    }

    #[test]
    fn a_large_log_keeps_only_its_last_whole_lines() {
        let path = std::env::temp_dir().join(format!("hello-trim-log-{}.log", std::process::id()));
        trim_log(&path, 10, 5).unwrap();
        fs::write(&path, "short\n").unwrap();
        trim_log(&path, 10, 5).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "short\n");
        fs::write(&path, "first line\nsecond line\nthird\n").unwrap();
        trim_log(&path, 10, 9).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "third\n");
        fs::remove_file(path).unwrap();
    }
}
