//! Finish (✓) and Cancel (✕) buttons beside the recording indicator while a dictation is
//! locked hands-free (a double tap of the shortcut). Finish stops and pastes, like pressing
//! the shortcut again; Cancel throws the recording away, like Escape.
//!
//! Each button is its own small borderless, non-activating panel. A borderless panel never
//! becomes the key window and the panel never activates Hello, so a click leaves the app the
//! text goes to in front and focused. The view accepts the first click, so one click is
//! enough.

use std::sync::OnceLock;
use std::sync::mpsc::SyncSender;

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSEvent, NSLineCapStyle, NSLineJoinStyle, NSPanel,
    NSStatusWindowLevel, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use crate::recognition::RecognitionControl;

/// Diameter of each round button.
const BUTTON_SIZE: f64 = 24.0;
/// Space between the pill and a button, and between the two buttons when they share a side.
const BUTTON_GAP: f64 = 6.0;

static CONTROLS: OnceLock<SyncSender<RecognitionControl>> = OnceLock::new();

/// Where button clicks go: the dictation listener's control channel.
pub fn connect(controls: SyncSender<RecognitionControl>) {
    let _ = CONTROLS.set(controls);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Finish,
    Cancel,
}

impl Kind {
    fn tooltip(self) -> &'static str {
        match self {
            Self::Finish => "Finish and paste",
            Self::Cancel => "Cancel",
        }
    }

    fn press(self) {
        let control = match self {
            Self::Finish => RecognitionControl::FinishHandsFree,
            Self::Cancel => RecognitionControl::CancelHandsFree,
        };
        tracing::info!(button = ?self, "hands-free button pressed");
        if let Some(controls) = CONTROLS.get()
            && let Err(error) = controls.try_send(control)
        {
            tracing::warn!(%error, "hands-free button could not reach dictation");
        }
    }
}

#[derive(Debug)]
struct ButtonIvars {
    kind: Kind,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ButtonIvars]
    struct HandsFreeButtonView;

    unsafe impl NSObjectProtocol for HandsFreeButtonView {}

    impl HandsFreeButtonView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            self.ivars().kind.press();
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            draw(self.ivars().kind, self.bounds());
        }
    }
);

impl HandsFreeButtonView {
    fn new(kind: Kind, mtm: MainThreadMarker) -> Retained<Self> {
        let frame = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(BUTTON_SIZE, BUTTON_SIZE),
        );
        let this = Self::alloc(mtm).set_ivars(ButtonIvars { kind });
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        this.setToolTip(Some(&NSString::from_str(kind.tooltip())));
        this
    }
}

/// A filled circle with a white tick (Finish, in the accent blue) or cross (Cancel, dark grey
/// with a thin rim so it reads on light and dark backgrounds).
fn draw(kind: Kind, bounds: NSRect) {
    let inset = 0.5;
    let circle = NSRect::new(
        NSPoint::new(bounds.origin.x + inset, bounds.origin.y + inset),
        NSSize::new(
            bounds.size.width - 2.0 * inset,
            bounds.size.height - 2.0 * inset,
        ),
    );
    let oval = NSBezierPath::bezierPathWithOvalInRect(circle);
    let (fill, rim) = match kind {
        Kind::Finish => (rgb(0.04, 0.52, 1.0), rgb(0.04, 0.52, 1.0)),
        Kind::Cancel => (rgb(0.17, 0.17, 0.18), rgb(0.35, 0.35, 0.37)),
    };
    fill.setFill();
    oval.fill();
    rim.setStroke();
    oval.setLineWidth(1.0);
    oval.stroke();

    let size = bounds.size.width;
    let point =
        |x: f64, y: f64| NSPoint::new(bounds.origin.x + x * size, bounds.origin.y + y * size);
    let mark = NSBezierPath::bezierPath();
    match kind {
        Kind::Finish => {
            mark.moveToPoint(point(0.30, 0.51));
            mark.lineToPoint(point(0.44, 0.37));
            mark.lineToPoint(point(0.70, 0.64));
        }
        Kind::Cancel => {
            mark.moveToPoint(point(0.35, 0.35));
            mark.lineToPoint(point(0.65, 0.65));
            mark.moveToPoint(point(0.35, 0.65));
            mark.lineToPoint(point(0.65, 0.35));
        }
    }
    mark.setLineWidth(2.0);
    mark.setLineCapStyle(NSLineCapStyle::Round);
    mark.setLineJoinStyle(NSLineJoinStyle::Round);
    rgb(1.0, 1.0, 1.0).setStroke();
    mark.stroke();
}

fn rgb(red: f64, green: f64, blue: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, 1.0)
}

/// One button in its own panel.
struct ButtonPanel {
    panel: Retained<NSPanel>,
}

impl ButtonPanel {
    fn new(kind: Kind, mtm: MainThreadMarker) -> Self {
        let frame = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(BUTTON_SIZE, BUTTON_SIZE),
        );
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            frame,
            NSWindowStyleMask::Borderless
                | NSWindowStyleMask::UtilityWindow
                | NSWindowStyleMask::NonactivatingPanel
                | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        );
        let view = HandsFreeButtonView::new(kind, mtm);
        panel.setContentView(Some(&view));
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setOpaque(false);
        panel.setHasShadow(true);
        panel.setHidesOnDeactivate(false);
        panel.setCanHide(false);
        panel.setBecomesKeyOnlyIfNeeded(true);
        panel.setLevel(NSStatusWindowLevel);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::CanJoinAllApplications
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        unsafe { panel.setReleasedWhenClosed(false) };
        Self { panel }
    }

    fn show_at(&self, center: NSPoint) {
        let origin = NSPoint::new(center.x - BUTTON_SIZE / 2.0, center.y - BUTTON_SIZE / 2.0);
        let frame = self.panel.frame();
        if (frame.origin.x - origin.x).abs() > 0.5 || (frame.origin.y - origin.y).abs() > 0.5 {
            self.panel.setFrameOrigin(origin);
        }
        if !self.panel.isVisible() {
            self.panel.orderFrontRegardless();
        }
    }

    fn hide(&self) {
        if self.panel.isVisible() {
            self.panel.orderOut(None);
        }
    }
}

impl Drop for ButtonPanel {
    fn drop(&mut self) {
        self.panel.close();
    }
}

/// Which side of the pill the buttons go on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ButtonSides {
    /// Cancel on the left, Finish on the right (the pill is centred).
    Around,
    /// Both to the right of the pill (it hugs the left edge of the screen).
    Right,
    /// Both to the left of the pill (it hugs the right edge of the screen).
    Left,
}

/// Button centres, Cancel first, for a pill of `pill_width` centred on `pill_center`.
pub fn button_centers(pill_center: NSPoint, pill_width: f64, sides: ButtonSides) -> [NSPoint; 2] {
    let half = pill_width / 2.0;
    let step = BUTTON_SIZE + BUTTON_GAP;
    let first = half + BUTTON_GAP + BUTTON_SIZE / 2.0;
    let at = |offset: f64| NSPoint::new(pill_center.x + offset, pill_center.y);
    match sides {
        ButtonSides::Around => [at(-first), at(first)],
        ButtonSides::Right => [at(first), at(first + step)],
        ButtonSides::Left => [at(-first - step), at(-first)],
    }
}

/// The pair of buttons, created on the main thread when first needed.
pub struct HandsFreeButtons {
    cancel: ButtonPanel,
    finish: ButtonPanel,
    shown: bool,
}

impl HandsFreeButtons {
    pub fn new(mtm: MainThreadMarker) -> Self {
        Self {
            cancel: ButtonPanel::new(Kind::Cancel, mtm),
            finish: ButtonPanel::new(Kind::Finish, mtm),
            shown: false,
        }
    }

    pub fn show(&mut self, pill_center: NSPoint, pill_width: f64, sides: ButtonSides) {
        let [cancel, finish] = button_centers(pill_center, pill_width, sides);
        self.cancel.show_at(cancel);
        self.finish.show_at(finish);
        if !self.shown {
            tracing::info!("hands-free buttons shown");
        }
        self.shown = true;
    }

    pub fn hide(&mut self) {
        if self.shown {
            self.cancel.hide();
            self.finish.hide();
            self.shown = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_sit_beside_the_pill_without_touching_it() {
        let center = NSPoint::new(500.0, 40.0);
        let [cancel, finish] = button_centers(center, 68.0, ButtonSides::Around);
        assert_eq!(cancel.y, 40.0);
        assert!(cancel.x + BUTTON_SIZE / 2.0 <= 500.0 - 34.0);
        assert!(finish.x - BUTTON_SIZE / 2.0 >= 500.0 + 34.0);
        assert_eq!(
            500.0 - cancel.x,
            finish.x - 500.0,
            "symmetric around the pill"
        );

        let [cancel, finish] = button_centers(center, 68.0, ButtonSides::Right);
        assert!(cancel.x - BUTTON_SIZE / 2.0 >= 534.0);
        assert!(finish.x - BUTTON_SIZE / 2.0 >= cancel.x + BUTTON_SIZE / 2.0);

        let [cancel, finish] = button_centers(center, 68.0, ButtonSides::Left);
        assert!(finish.x + BUTTON_SIZE / 2.0 <= 466.0);
        assert!(cancel.x < finish.x, "Cancel stays on the left");
    }
}
