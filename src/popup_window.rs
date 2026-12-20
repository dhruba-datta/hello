//! What Hello's small floating windows share: the notice pill (`notice_pill`) and the meeting
//! card (`meeting_offer`). They float above other apps, never take the keyboard, sit on the
//! screen with the pointer, and fade in and out with a short slide.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, Context, DisplayId, Pixels, Render, Styled,
    Timer, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, point,
    prelude::*, px, size,
};

/// How far a window's content moves while it appears.
pub const SLIDE: f32 = 10.0;
const APPEAR: Duration = Duration::from_millis(260);
const DISAPPEAR: Duration = Duration::from_millis(160);

/// The screen with the pointer, in points: its size, and what the menu bar and the Dock take.
pub struct PointerScreen {
    display: Option<DisplayId>,
    /// Its top left corner in macOS screen coordinates, where up is positive.
    corner: (f64, f64),
    pub width: f32,
    pub height: f32,
    pub menu_bar: f32,
    pub dock: f32,
}

impl PointerScreen {
    pub fn find(cx: &App) -> Self {
        Self::under_pointer(cx).unwrap_or_else(|| {
            let display = cx.primary_display();
            let size = display
                .as_ref()
                .map(|display| display.bounds().size)
                .unwrap_or_default();
            Self {
                display: display.map(|display| display.id()),
                corner: (0.0, f64::from(f32::from(size.height))),
                width: size.width.into(),
                height: size.height.into(),
                menu_bar: 0.0,
                dock: 0.0,
            }
        })
    }

    fn under_pointer(cx: &App) -> Option<Self> {
        use objc2_app_kit::{NSEvent, NSScreen};
        use objc2_foundation::{NSNumber, ns_string};

        let mtm = objc2::MainThreadMarker::new()?;
        let pointer = NSEvent::mouseLocation();
        let screens = NSScreen::screens(mtm);
        let screen = screens
            .iter()
            .find(|screen| {
                let frame = screen.frame();
                (frame.origin.x..frame.origin.x + frame.size.width).contains(&pointer.x)
                    // The very top row of a screen reports its full height.
                    && pointer.y >= frame.origin.y
                    && pointer.y <= frame.origin.y + frame.size.height
            })
            .or_else(|| screens.iter().next())?;
        let number = screen
            .deviceDescription()
            .objectForKey(ns_string!("NSScreenNumber"))?
            .downcast::<NSNumber>()
            .ok()?
            .unsignedIntValue();
        let display = cx
            .displays()
            .into_iter()
            .find(|display| u32::from(display.id()) == number)?;
        let (frame, visible) = (screen.frame(), screen.visibleFrame());
        let top = frame.origin.y + frame.size.height;
        Some(Self {
            display: Some(display.id()),
            corner: (frame.origin.x, top),
            width: frame.size.width as f32,
            height: frame.size.height as f32,
            menu_bar: (top - visible.origin.y - visible.size.height).max(0.0) as f32,
            dock: (visible.origin.y - frame.origin.y).max(0.0) as f32,
        })
    }

    /// A part of this screen; `left` and `top` count from its top left corner.
    pub fn area(&self, left: f32, top: f32, width: f32, height: f32) -> ScreenArea {
        let (x, y) = self.corner;
        ScreenArea {
            left: x + f64::from(left),
            right: x + f64::from(left + width),
            top: y - f64::from(top),
            bottom: y - f64::from(top + height),
        }
    }

    /// A floating window on this screen; `left` and `top` count from its top left corner.
    pub fn window(&self, left: f32, top: f32, width: f32, height: f32) -> WindowOptions {
        let bounds = Bounds::<Pixels> {
            origin: point(px(left), px(top)),
            size: size(px(width), px(height)),
        };
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: self.display,
            titlebar: None,
            window_background: WindowBackgroundAppearance::Transparent,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        }
    }
}

/// Where something is on the screens, to ask whether the pointer is on it. A window that never
/// takes the keyboard isn't told when the pointer leaves it, so hover events can't be used.
#[derive(Clone, Copy)]
pub struct ScreenArea {
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
}

impl ScreenArea {
    pub fn has_pointer(&self) -> bool {
        let pointer = objc2_app_kit::NSEvent::mouseLocation();
        self.contains(pointer.x, pointer.y)
    }

    fn contains(&self, x: f64, y: f64) -> bool {
        (self.left..self.right).contains(&x) && (self.bottom..self.top).contains(&y)
    }
}

/// The one colour of these windows. They have no border and no shadow, so the light one is a
/// little darker than a white page.
pub fn surface() -> gpui::Rgba {
    gpui::rgb(if crate::desktop_ui::is_light() {
        0xebebf0
    } else {
        0x1f1f22
    })
}

/// `surface`, 10% see-through; everything on it stays solid. Don't put a shadow behind it: the
/// toolkit adds the two up, and the window turns solid and grey.
pub fn background() -> gpui::Rgba {
    gpui::Rgba {
        a: 0.9,
        ..surface()
    }
}

/// Whether Reduce motion is on in System Settings; windows then only fade.
pub fn motion_is_reduced() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// Fades `content` in, or out when `closing`. Its top margin goes from `hidden` to `shown`,
/// so it slides unless the two are equal.
pub fn fade<E>(content: E, closing: bool, hidden: f32, shown: f32) -> AnyElement
where
    E: Styled + IntoElement + 'static,
{
    let (name, length) = if closing {
        ("disappear", DISAPPEAR)
    } else {
        ("appear", APPEAR)
    };
    content
        .with_animation(
            name,
            Animation::new(length).with_easing(gpui::ease_out_quint()),
            move |content, progress| {
                let visible = if closing { 1.0 - progress } else { progress };
                content
                    .mt(px(hidden + (shown - hidden) * visible))
                    .opacity(visible)
            },
        )
        .into_any_element()
}

/// macOS's own shadow follows the window, not the rounded shape in it, and shows as a thin
/// rectangle around it.
pub fn drop_system_shadow() {
    use objc2_app_kit::{NSApplication, NSPopUpMenuWindowLevel};
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    // Only these windows float at this level; the toolkit doesn't hand out its own.
    for window in NSApplication::sharedApplication(mtm).windows().iter() {
        if window.level() == NSPopUpMenuWindowLevel {
            window.setHasShadow(false);
        }
    }
}

/// Removes the window once its content has faded out.
pub fn remove_after_fade<T: Render>(window: &mut Window, cx: &mut Context<T>) {
    cx.spawn_in(window, async move |_, cx| {
        Timer::after(DISAPPEAR).await;
        let _ = cx.update(|window, _| window.remove_window());
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_area_on_a_second_screen_knows_its_pointer() {
        // A 2560×1440 screen to the right of and above the main one.
        let screen = PointerScreen {
            display: None,
            corner: (1512.0, 1689.0),
            width: 2560.0,
            height: 1440.0,
            menu_bar: 30.0,
            dock: 0.0,
        };
        let area = screen.area(1000.0, 1200.0, 400.0, 80.0);
        assert!(area.contains(2512.0, 480.0));
        assert!(area.contains(2911.0, 410.0));
        assert!(!area.contains(2511.0, 480.0));
        assert!(!area.contains(2912.0, 480.0));
        assert!(!area.contains(2600.0, 490.0));
        assert!(!area.contains(2600.0, 408.0));
    }
}
