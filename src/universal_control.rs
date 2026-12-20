//! Which Mac the pointer is on while Universal Control shares one pointer and keyboard
//! between Macs.
//!
//! The pointer moves to the other Mac at once, but the keyboard only follows at the next
//! click there. Until then this Mac still hears the dictation shortcut although the owner is
//! looking at the other one. The front app doesn't tell: it can still be an app here.
//!
//! macOS publishes where the input goes as the state of a Darwin notification. The name isn't
//! documented, so a missing or unknown state always means "the pointer is here".

use std::ffi::{CString, c_char, c_int};
use std::sync::OnceLock;
use std::time::Duration;

use crate::audio::CaptureInstant;
use crate::dictation::MINIMUM_HOLD_DURATION;

const BUNDLE: &str = "com.apple.universalcontrol";
/// The pointer is on another Mac. (Bit 0 says the same of the keyboard.)
const POINTER_AWAY: u64 = 1 << 1;
const KNOWN_STATES: u64 = 0b11;
/// Two refused presses this close together are a double tap, so worth explaining.
const PRESSED_AGAIN: Duration = Duration::from_secs(1);

unsafe extern "C" {
    fn notify_register_check(name: *const c_char, token: *mut c_int) -> u32;
    fn notify_get_state(token: c_int, state: *mut u64) -> u32;
}

/// Whether the pointer is on another Mac right now.
pub fn pointer_is_on_another_mac() -> bool {
    // The state outlives Universal Control if it quits or crashes, so ask whether it runs.
    input_state().is_some_and(pointer_away) && is_running()
}

fn pointer_away(state: u64) -> bool {
    state & !KNOWN_STATES == 0 && state & POINTER_AWAY != 0
}

fn input_state() -> Option<u64> {
    static TOKEN: OnceLock<Option<c_int>> = OnceLock::new();
    let token = (*TOKEN.get_or_init(|| {
        // SAFETY: A plain query with no arguments.
        let user = unsafe { libc::getuid() };
        let name = CString::new(format!("user.uid.{user}.{BUNDLE}.inputstate")).ok()?;
        let mut token = 0;
        // SAFETY: The name is a valid C string and the token is written before returning.
        (unsafe { notify_register_check(name.as_ptr(), &mut token) } == 0).then_some(token)
    }))?;
    let mut state = 0;
    // SAFETY: The token stays registered for the life of the process.
    (unsafe { notify_get_state(token, &mut state) } == 0).then_some(state)
}

fn is_running() -> bool {
    objc2::rc::autoreleasepool(|_| {
        !objc2_app_kit::NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &objc2_foundation::NSString::from_str(BUNDLE),
        )
        .is_empty()
    })
}

/// Shortcut presses Hello ignored because the pointer is on another Mac. It explains itself
/// once the press is clearly meant as a dictation: held, or pressed twice. A quick press may
/// be the start of another shortcut that shares the key.
#[derive(Default)]
pub struct RefusedPress {
    waiting: Option<CaptureInstant>,
    last: Option<CaptureInstant>,
}

impl RefusedPress {
    /// Notes a refused press; true when it should be explained now.
    pub fn refuse(&mut self, at: CaptureInstant) -> bool {
        let again = self
            .last
            .is_some_and(|last| at.duration_since(last) < PRESSED_AGAIN);
        self.last = (!again).then_some(at);
        self.waiting = (!again).then_some(at);
        again
    }

    /// True once, when the refused press is still held after the shortest dictation's time.
    pub fn held_long_enough(&mut self, now: CaptureInstant, held: impl FnOnce() -> bool) -> bool {
        let Some(at) = self.waiting else {
            return false;
        };
        if !held() {
            self.waiting = None;
            return false;
        }
        if now.duration_since(at) < MINIMUM_HOLD_DURATION {
            return false;
        }
        *self = Self::default();
        true
    }
}

pub fn explain() {
    crate::notice::show(
        crate::desktop_ui::Glyph::Cursor,
        "Your mouse is on your other Mac",
        "Click once on that Mac, then dictate. Your keyboard moves there when you click.",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(milliseconds: u64) -> CaptureInstant {
        CaptureInstant::from_nanos(milliseconds * 1_000_000)
    }

    #[test]
    fn only_the_pointer_decides_and_unknown_states_mean_here() {
        assert!(!pointer_away(0)); // both here
        assert!(!pointer_away(1)); // back here, the keyboard still there
        assert!(pointer_away(2)); // just moved there, the keyboard still here
        assert!(pointer_away(3)); // both there
        assert!(!pointer_away(6));
        assert!(!pointer_away(u64::MAX));
    }

    #[test]
    fn a_held_press_is_explained_once() {
        let mut refused = RefusedPress::default();
        assert!(!refused.held_long_enough(at(0), || true));
        assert!(!refused.refuse(at(1_000)));
        assert!(!refused.held_long_enough(at(1_100), || true));
        assert!(refused.held_long_enough(at(1_400), || true));
        assert!(!refused.held_long_enough(at(1_500), || true));
    }

    #[test]
    fn a_quick_press_is_explained_only_when_repeated() {
        let mut refused = RefusedPress::default();
        assert!(!refused.refuse(at(1_000)));
        assert!(!refused.held_long_enough(at(1_100), || false));
        assert!(!refused.held_long_enough(at(1_500), || true));
        assert!(refused.refuse(at(1_600)));
        assert!(!refused.refuse(at(9_000)));
    }
}
