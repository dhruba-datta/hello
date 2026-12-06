//! Stops a launch-time freeze in the window library.
//!
//! macOS sometimes tells a window it became the key window when it did not: while it
//! restores windows at launch, and when a pop-up opens while Hello is in the background.
//! The library answers by asking the window to resign key status, but it does so while
//! holding the window's lock. Resigning reports back to the same handler, which waits for
//! that lock forever, and Hello's main thread stops: dictation still records on its own
//! threads, but the indicator, windows and notices never update.
//!
//! This replaces the "became key" handler on the library's window classes with one that
//! answers the false report the same way, without the lock, and hands every real report
//! to the original handler unchanged.

use std::sync::OnceLock;

use objc2::msg_send;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::sel;

type Handler = unsafe extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject);

static ORIGINAL: OnceLock<Handler> = OnceLock::new();

/// The library's window classes, registered before `main` runs.
const WINDOW_CLASSES: [&std::ffi::CStr; 2] = [c"GPUIWindow", c"GPUIPanel"];

unsafe extern "C-unwind" fn did_become_key(
    window: &AnyObject,
    selector: Sel,
    notification: *mut AnyObject,
) {
    // SAFETY: `window` is an NSWindow subclass; these are plain AppKit calls on the main thread.
    let is_key: bool = unsafe { msg_send![window, isKeyWindow] };
    if !is_key {
        // The false report: resign as the library intends, but with no lock held, so the
        // resign handler it triggers can run.
        let _: () = unsafe { msg_send![window, resignKeyWindow] };
        return;
    }
    if let Some(original) = ORIGINAL.get() {
        // SAFETY: the library's own handler, called with the arguments AppKit gave us.
        unsafe { original(window, selector, notification) };
    }
}

/// Installs the safe handler. Call once, early in `main`, before any window opens.
/// Returns how many window classes were patched.
pub fn install() -> usize {
    let selector = sel!(windowDidBecomeKey:);
    let mut patched = 0;
    for name in WINDOW_CLASSES {
        let Some(class) = AnyClass::get(name) else {
            tracing::warn!(class = ?name, "window class not found; key-window fix not applied");
            continue;
        };
        let Some(method) = class.instance_method(selector) else {
            continue;
        };
        // SAFETY: both functions have the `windowDidBecomeKey:` signature
        // (self, _cmd, NSNotification*) and return nothing.
        let replacement: Imp =
            unsafe { std::mem::transmute::<Handler, Imp>(did_become_key as Handler) };
        if std::ptr::fn_addr_eq(method.implementation(), replacement) {
            patched += 1;
            continue;
        }
        let previous = unsafe { method.set_implementation(replacement) };
        // Both classes share the library's one handler; keep the first we replace.
        let previous: Handler = unsafe { std::mem::transmute::<Imp, Handler>(previous) };
        let _ = ORIGINAL.set(previous);
        patched += 1;
    }
    patched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_the_became_key_handler_on_both_window_classes() {
        assert_eq!(install(), 2);
        // Installing twice keeps the library's handler as the original.
        assert_eq!(install(), 2);
        let replacement: Imp =
            unsafe { std::mem::transmute::<Handler, Imp>(did_become_key as Handler) };
        for name in WINDOW_CLASSES {
            let method = AnyClass::get(name)
                .and_then(|class| class.instance_method(sel!(windowDidBecomeKey:)))
                .expect("the library registers its window classes");
            assert!(std::ptr::fn_addr_eq(method.implementation(), replacement));
        }
        let original = *ORIGINAL.get().expect("the original handler is kept");
        let original: Imp = unsafe { std::mem::transmute::<Handler, Imp>(original) };
        assert!(!std::ptr::fn_addr_eq(original, replacement));
    }
}
