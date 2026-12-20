//! Short notices Hello shows in a pill under the menu bar (`notice_pill`): "Couldn't paste
//! here", "Hello can't hear its shortcut". Any thread can queue one; the main loop in
//! `meeting_watcher` shows it. Keep the body to one short line.

use std::sync::{Mutex, OnceLock};

use crate::desktop_ui::Glyph;

#[derive(Clone, Debug)]
pub struct Notice {
    pub icon: Glyph,
    pub title: &'static str,
    pub body: String,
    /// Stays longer: something is lost or not recorded unless the owner acts.
    pub important: bool,
}

fn pending() -> &'static Mutex<Option<Notice>> {
    static PENDING: OnceLock<Mutex<Option<Notice>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(None))
}

/// Queues a notice. Only the latest one waits; the window shows one at a time.
pub fn show(icon: Glyph, title: &'static str, body: impl Into<String>) {
    queue(icon, title, body.into(), false);
}

/// `show` for text or recordings the owner must act on; it stays on screen longer.
pub fn show_important(icon: Glyph, title: &'static str, body: impl Into<String>) {
    queue(icon, title, body.into(), true);
}

fn queue(icon: Glyph, title: &'static str, body: String, important: bool) {
    let notice = Notice {
        icon,
        title,
        body,
        important,
    };
    tracing::info!(title, body = %notice.body, "notice");
    *pending().lock().unwrap_or_else(|error| error.into_inner()) = Some(notice);
}

/// The next notice to show, if any. Called from the main loop.
pub(crate) fn take() -> Option<Notice> {
    pending()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()
}

/// `preview notice`: a short one, two that need acting on, and one with a long reason.
pub(crate) fn show_samples() {
    let samples: [fn(); 4] = [
        crate::universal_control::explain,
        crate::paste::explain_clipboard,
        crate::meeting::explain_not_recording_yet,
        || {
            show(
                Glyph::Wand,
                "Transform not applied",
                "The AI model could not finish this in time. Select a shorter piece of text, then press the shortcut again.",
            )
        },
    ];
    let only = std::env::var("HELLO_PREVIEW_NOTICE")
        .ok()
        .and_then(|number| number.parse::<usize>().ok());
    for sample in samples
        .iter()
        .enumerate()
        .filter(|(index, _)| only.is_none_or(|only| only == *index))
        .map(|(_, sample)| sample)
        .cycle()
    {
        sample();
        std::thread::sleep(std::time::Duration::from_secs(8));
    }
}
