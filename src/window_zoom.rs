//! The size Hello's window zooms to (double-click on the top, Window › Zoom).
//!
//! macOS zooms a window to the usable part of its screen, leaving out the Dock only when
//! the Dock is on that screen at that moment. With two screens the Dock moves to whichever
//! screen the pointer swipes down on, so a window zoomed on the other screen ends up behind
//! it. Hello leaves room for the Dock on every screen instead.

use objc2::msg_send;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::sel;
use objc2_foundation::{NSPoint, NSRect, NSSize};

/// The window library's window classes, registered before `main` runs.
const WINDOW_CLASSES: [&std::ffi::CStr; 2] = [c"GPUIWindow", c"GPUIPanel"];

/// The room the Dock takes at each edge of a screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DockRoom {
    bottom: f64,
    left: f64,
    right: f64,
}

impl DockRoom {
    /// The room taken out of `frame` to give `visible` (the menu bar is at the top only).
    fn of(frame: NSRect, visible: NSRect) -> Self {
        Self {
            bottom: (visible.origin.y - frame.origin.y).max(0.0),
            left: (visible.origin.x - frame.origin.x).max(0.0),
            right: ((frame.origin.x + frame.size.width) - (visible.origin.x + visible.size.width))
                .max(0.0),
        }
    }

    fn widest(self, other: Self) -> Self {
        Self {
            bottom: self.bottom.max(other.bottom),
            left: self.left.max(other.left),
            right: self.right.max(other.right),
        }
    }
}

/// The zoomed frame: the screen's usable area, also clear of the Dock if the Dock takes
/// room on another screen (where it can move to at any time).
fn zoomed_frame(frame: NSRect, visible: NSRect, dock_anywhere: DockRoom) -> NSRect {
    let own = DockRoom::of(frame, visible);
    let bottom = (dock_anywhere.bottom - own.bottom).max(0.0);
    let left = (dock_anywhere.left - own.left).max(0.0);
    let right = (dock_anywhere.right - own.right).max(0.0);
    NSRect::new(
        NSPoint::new(visible.origin.x + left, visible.origin.y + bottom),
        NSSize::new(
            (visible.size.width - left - right).max(0.0),
            (visible.size.height - bottom).max(0.0),
        ),
    )
}

unsafe extern "C-unwind" fn will_use_standard_frame(
    _delegate: &AnyObject,
    _selector: Sel,
    window: *mut AnyObject,
    default_frame: NSRect,
) -> NSRect {
    if window.is_null() {
        return default_frame;
    }
    // SAFETY: plain AppKit queries on the main thread, where AppKit calls this method.
    unsafe {
        let screen: *mut AnyObject = msg_send![window, screen];
        if screen.is_null() {
            return default_frame;
        }
        let frame: NSRect = msg_send![screen, frame];
        let visible: NSRect = msg_send![screen, visibleFrame];
        let Some(screen_class) = AnyClass::get(c"NSScreen") else {
            return default_frame;
        };
        let screens: *mut AnyObject = msg_send![screen_class, screens];
        let count: usize = if screens.is_null() {
            0
        } else {
            msg_send![screens, count]
        };
        let mut dock = DockRoom::default();
        for index in 0..count {
            let other: *mut AnyObject = msg_send![screens, objectAtIndex: index];
            let other_frame: NSRect = msg_send![other, frame];
            let other_visible: NSRect = msg_send![other, visibleFrame];
            dock = dock.widest(DockRoom::of(other_frame, other_visible));
        }
        zoomed_frame(frame, visible, dock)
    }
}

/// Gives the library's window classes Hello's zoom size. Call once, before any window
/// opens. Returns how many classes now have it.
pub fn install() -> usize {
    let selector = sel!(windowWillUseStandardFrame:defaultFrame:);
    let types = c"{CGRect={CGPoint=dd}{CGSize=dd}}@:@{CGRect={CGPoint=dd}{CGSize=dd}}";
    // SAFETY: the function matches `windowWillUseStandardFrame:defaultFrame:`
    // (self, _cmd, NSWindow*, NSRect) -> NSRect, as the type string says.
    let imp: Imp = unsafe {
        std::mem::transmute::<
            unsafe extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject, NSRect) -> NSRect,
            Imp,
        >(will_use_standard_frame)
    };
    let mut installed = 0;
    for name in WINDOW_CLASSES {
        let Some(class) = AnyClass::get(name) else {
            tracing::warn!(class = ?name, "window class not found; zoom size not set");
            continue;
        };
        if class.instance_method(selector).is_none() {
            // SAFETY: adds a method to a registered class; the library defines none here.
            let added = unsafe {
                objc2::ffi::class_addMethod(
                    class as *const AnyClass as *mut AnyClass,
                    selector,
                    imp,
                    types.as_ptr(),
                )
            };
            if !added.as_bool() {
                continue;
            }
        }
        installed += 1;
    }
    installed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    #[test]
    fn leaves_room_for_a_dock_that_is_on_another_screen() {
        // The owner's setup: MacBook screen without the Dock, BenQ with a 77 pt Dock.
        let macbook = (rect(0.0, 0.0, 1512.0, 982.0), rect(0.0, 0.0, 1512.0, 949.0));
        let benq = (
            rect(1512.0, 362.0, 2560.0, 1440.0),
            rect(1512.0, 439.0, 2560.0, 1363.0),
        );
        let dock = DockRoom::of(macbook.0, macbook.1).widest(DockRoom::of(benq.0, benq.1));
        assert_eq!(
            zoomed_frame(macbook.0, macbook.1, dock),
            rect(0.0, 77.0, 1512.0, 872.0)
        );
        // On the screen with the Dock, exactly the usable area, as macOS does.
        assert_eq!(zoomed_frame(benq.0, benq.1, dock), benq.1);
    }

    #[test]
    fn a_side_dock_or_no_dock_is_handled() {
        let screen = rect(0.0, 0.0, 1512.0, 982.0);
        let visible = rect(0.0, 0.0, 1512.0, 949.0);
        assert_eq!(zoomed_frame(screen, visible, DockRoom::default()), visible);
        let left_dock = DockRoom {
            left: 64.0,
            ..DockRoom::default()
        };
        assert_eq!(
            zoomed_frame(screen, visible, left_dock),
            rect(64.0, 0.0, 1448.0, 949.0)
        );
    }

    #[test]
    fn the_window_classes_get_the_zoom_size() {
        assert_eq!(install(), 2);
        assert_eq!(install(), 2);
    }
}
