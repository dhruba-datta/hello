//! Keeps Hello in the Apps library.
//!
//! The Apps library shows one entry per app. When macOS knows other copies of Hello (an old
//! one in the Trash, one in Downloads, the one on an opened Hello.dmg), it can pick a copy it
//! won't show and list none, while search still finds Hello (seen on the owner's second Mac,
//! 2026-12-21). So when Hello runs from an Applications folder, it takes the other copies off
//! macOS's list of apps and registers itself again. The files are never touched.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const BUNDLE_ID: &str = "app.hello.dictation";
const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
/// Waits until Hello has settled after starting, so this never slows the launch.
const START_DELAY: Duration = Duration::from_secs(20);

/// Runs the check once, in the background, a little after Hello starts.
pub fn tidy_in_background() {
    let _ = std::thread::Builder::new()
        .name("hello-app-registration".into())
        .spawn(|| {
            std::thread::sleep(START_DELAY);
            if let Some(own) = own_bundle() {
                tidy(&own);
            }
        });
}

/// The Hello.app this program runs from.
fn own_bundle() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?.canonicalize().ok()?;
    executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .map(Path::to_path_buf)
}

/// Whether `bundle` is installed: in /Applications or ~/Applications, not on a disk image,
/// in Downloads or in a build folder.
fn installed(bundle: &Path) -> bool {
    let home_applications =
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications"));
    bundle.parent().is_some_and(|folder| {
        folder == Path::new("/Applications") || home_applications.as_deref() == Some(folder)
    })
}

/// Takes every other registered copy of Hello off macOS's list and registers `own` again.
/// Returns how many copies were taken off.
pub fn tidy(own: &Path) -> usize {
    if !installed(own) || !Path::new(LSREGISTER).exists() {
        return 0;
    }
    let Ok(dump) = Command::new(LSREGISTER).arg("-dump").output() else {
        return 0;
    };
    let dump = String::from_utf8_lossy(&dump.stdout);
    let others: Vec<String> = registered_copies(&dump, BUNDLE_ID)
        .into_iter()
        .filter(|path| Path::new(path) != own)
        .collect();
    if others.is_empty() {
        return 0;
    }
    for other in &others {
        let _ = Command::new(LSREGISTER).arg("-u").arg(other).output();
    }
    let _ = Command::new(LSREGISTER).arg("-f").arg(own).output();
    // Only the count: the paths can name the owner's folders.
    tracing::info!(
        copies = others.len(),
        "took other copies of Hello off the app list, so the Apps library shows this one"
    );
    others.len()
}

/// The paths of every record in an `lsregister -dump` with this bundle id.
fn registered_copies(dump: &str, bundle_id: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut path: Option<String> = None;
    for line in dump.lines() {
        if let Some(rest) = line.strip_prefix("path:") {
            let rest = rest.trim();
            // "/Applications/Hello.app (0x16c8)": the number is the record's id.
            let rest = match rest.rfind(" (0x") {
                Some(at) if rest.ends_with(')') => &rest[..at],
                _ => rest,
            };
            path = Some(rest.to_string());
        } else if let Some(rest) = line.strip_prefix("identifier:") {
            if let Some(found_path) = path.take()
                && rest.trim() == bundle_id
                && !found.contains(&found_path)
            {
                found.push(found_path);
            }
        } else if line.starts_with("----") {
            path = None;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_found_in_the_app_list() {
        let dump = "\
--------------------------------------------------------------------------------
path:                       /Applications/Hello.app (0x16c8)
name:                       Hello
identifier:                 app.hello.dictation
--------------------------------------------------------------------------------
path:                       /Users/someone/.Trash/Hello (replaced 2026-12-21 03.14.40).app (0x1700)
identifier:                 app.hello.dictation
--------------------------------------------------------------------------------
path:                       /Users/someone/Library/Caches/app.hello.dictation/org.sparkle-project.Sparkle/Launcher/x/Updater.app (0x1648)
identifier:                 org.sparkle-project.Sparkle.Updater
--------------------------------------------------------------------------------
path:                       /Volumes/Hello/Hello.app (0x1710)
identifier:                 app.hello.dictation
--------------------------------------------------------------------------------
path:                       /Applications/Other.app (0x1720)
identifier:                 com.example.other
";
        assert_eq!(
            registered_copies(dump, BUNDLE_ID),
            vec![
                "/Applications/Hello.app".to_string(),
                "/Users/someone/.Trash/Hello (replaced 2026-12-21 03.14.40).app".to_string(),
                "/Volumes/Hello/Hello.app".to_string(),
            ]
        );
    }

    #[test]
    fn only_an_installed_copy_tidies_up() {
        assert!(installed(Path::new("/Applications/Hello.app")));
        assert!(!installed(Path::new("/Volumes/Hello/Hello.app")));
        assert!(!installed(Path::new("/Users/someone/Downloads/Hello.app")));
        assert!(!installed(Path::new("/Applications/Tools/Hello.app")));
    }

    /// Registers a stray copy, tidies as if Hello ran from /Applications, and shows the
    /// result. Needs /Applications/Hello.app and a stray copy at HELLO_STRAY_COPY.
    #[test]
    #[ignore = "changes this Mac's app list"]
    fn takes_a_stray_copy_off_the_app_list() {
        let stray = std::env::var("HELLO_STRAY_COPY").expect("HELLO_STRAY_COPY");
        let _ = Command::new(LSREGISTER).arg("-f").arg(&stray).output();
        let list = || {
            let dump = Command::new(LSREGISTER).arg("-dump").output().unwrap();
            registered_copies(&String::from_utf8_lossy(&dump.stdout), BUNDLE_ID)
        };
        assert!(list().contains(&stray), "the stray copy wasn't registered");
        let taken = tidy(Path::new("/Applications/Hello.app"));
        println!("took {taken} copies off; left: {:?}", list());
        assert!(taken >= 1);
        assert_eq!(list(), vec!["/Applications/Hello.app".to_string()]);
    }
}
