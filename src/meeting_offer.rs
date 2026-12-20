//! "Meeting detected": the card that offers to take notes when a call starts. It sits at the
//! bottom centre, above the Dock and the dictation indicator, and goes away by itself unless
//! the pointer is on it. Notetaker in the menu bar and the shortcut still start notes.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, FontWeight, Image, IntoElement, Render, SharedString, Timer, Window,
    WindowHandle, div, img, prelude::*, px,
};

use crate::desktop_ui::{Glyph, glyph, rgb};
use crate::meeting_detection::{MeetingCandidate, MeetingSource};
use crate::popup_window::{
    PointerScreen, SLIDE, ScreenArea, background, drop_system_shadow, fade, motion_is_reduced,
    remove_after_fade, surface,
};

const WIDTH: f32 = 416.0;
const HEIGHT: f32 = 80.0;
/// How far the close button reaches over the card's corner.
const CORNER: f32 = 10.0;
const CLOSE_SIZE: f32 = 24.0;
/// Room under the card for the dictation indicator (64 pt window, 14 pt above the Dock).
const BOTTOM_GAP: f32 = 84.0;
const LOGO: f32 = 32.0;
const STAY: Duration = Duration::from_secs(20);
const TICK: Duration = Duration::from_millis(100);

/// The card's title and the line under it. A call without its own name is titled by what
/// happened, never "Google Meet meeting".
fn headline(title: &str, source: MeetingSource) -> (SharedString, SharedString) {
    let platform = source.label();
    if crate::meeting::has_default_title(title) || title.trim() == platform {
        ("Meeting detected".into(), platform.into())
    } else {
        (
            title.trim().to_string().into(),
            format!("{platform} \u{b7} Meeting detected").into(),
        )
    }
}

/// The icon of the app the call runs in, from this Mac.
fn app_logo(candidate: &MeetingCandidate) -> Option<Arc<Image>> {
    let bundle = candidate.window_app.or(candidate.app)?;
    let path = objc2_app_kit::NSWorkspace::sharedWorkspace()
        .URLForApplicationWithBundleIdentifier(&objc2_foundation::NSString::from_str(bundle))?
        .path()?
        .to_string();
    crate::application_catalog::metadata(path.as_ref())
        .ok()?
        .icon
}

/// `take_notes` starts the notes; false means Hello is busy and the card stays.
pub fn open(
    candidate: &MeetingCandidate,
    take_notes: impl Fn() -> bool + 'static,
    cx: &mut App,
) -> gpui::Result<WindowHandle<MeetingOffer>> {
    let screen = PointerScreen::find(cx);
    let left = (screen.width - WIDTH) / 2.0;
    let top = screen.height - screen.dock - BOTTOM_GAP - HEIGHT;
    let options = screen.window(
        left - CORNER,
        top - CORNER,
        WIDTH + CORNER,
        CORNER + HEIGHT + SLIDE,
    );
    let area = screen.area(left - CORNER, top - CORNER, WIDTH + CORNER, HEIGHT + CORNER);
    let (title, detail) = headline(&candidate.title, candidate.source);
    let logo = app_logo(candidate);
    cx.open_window(options, |window, cx| {
        cx.new(|cx| {
            cx.spawn_in(window, async move |offer, cx| {
                let mut shown = Duration::ZERO;
                while shown < STAY {
                    Timer::after(TICK).await;
                    match offer.update(cx, |offer: &mut MeetingOffer, cx| offer.follow_pointer(cx))
                    {
                        Ok(true) => {}
                        Ok(false) => shown += TICK,
                        Err(_) => return,
                    }
                }
                let _ = offer.update_in(cx, |offer, window, cx| offer.close(window, cx));
            })
            .detach();
            drop_system_shadow();
            MeetingOffer {
                title,
                detail,
                logo,
                take_notes: Box::new(take_notes),
                still: motion_is_reduced(),
                area,
                hovered: false,
                // A preview can show the close button without a real pointer.
                held: candidate.key == "preview"
                    && std::env::var_os("HELLO_PREVIEW_HOVER").is_some(),
                closing: false,
            }
        })
    })
}

pub struct MeetingOffer {
    title: SharedString,
    detail: SharedString,
    logo: Option<Arc<Image>>,
    take_notes: Box<dyn Fn() -> bool>,
    still: bool,
    area: ScreenArea,
    hovered: bool,
    held: bool,
    closing: bool,
}

impl MeetingOffer {
    /// Shows the close button while the pointer is on the card; true while it is.
    fn follow_pointer(&mut self, cx: &mut Context<Self>) -> bool {
        let hovered = self.held || self.area.has_pointer();
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
        hovered
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.closing {
            self.closing = true;
            cx.notify();
            remove_after_fade(window, cx);
        }
    }

    fn logo(&self) -> AnyElement {
        match &self.logo {
            Some(logo) => img(logo.clone())
                .size(px(LOGO))
                .flex_none()
                .into_any_element(),
            None => div()
                .size(px(LOGO))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.0))
                .bg(rgb(0x2c2c31))
                .child(glyph(Glyph::People, 17.0, 0xd1d1d6))
                .into_any_element(),
        }
    }

    fn take_notes_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Light on the dark card and dark on the light one, so it is the first thing seen.
        div()
            .id("take-notes")
            .h(px(40.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.0))
            .pl(px(8.0))
            .pr(px(14.0))
            .rounded(px(10.0))
            .bg(rgb(0xf5f5f7))
            .text_size(px(12.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(0x1c1c1e))
            .cursor_pointer()
            .hover(|style| style.opacity(0.9))
            .active(|style| style.opacity(0.8))
            .child(
                div()
                    .size(px(24.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .bg(rgb(0x1c1c1e))
                    .child(glyph(Glyph::Notes, 14.0, 0xf5f5f7)),
            )
            .child("Take notes")
            .on_click(cx.listener(|offer, _, window, cx| {
                if !offer.closing && (offer.take_notes)() {
                    offer.close(window, cx);
                }
            }))
    }
}

impl Render for MeetingOffer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::desktop_ui::apply_theme(crate::app_settings::color_theme(), window.appearance());
        let card = div()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .flex()
            .items_center()
            .gap(px(12.0))
            .px(px(14.0))
            .bg(background())
            .rounded(px(16.0))
            .child(self.logo())
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.0))
                            .line_height(px(19.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xf5f5f7))
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .size(px(6.0))
                                    .flex_none()
                                    .rounded(px(2.0))
                                    .bg(rgb(0x30d158)),
                            )
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_size(px(12.0))
                                    .line_height(px(17.0))
                                    .text_color(rgb(0xa1a1a6))
                                    .child(self.detail.clone()),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .text_color(rgb(0x8e8e96))
                            .child("Let others know you're recording"),
                    ),
            )
            .child(self.take_notes_button(cx));
        let close = div()
            .id("close-offer")
            .absolute()
            .top(px(-CORNER))
            .left(px(-CORNER))
            .size(px(CLOSE_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(surface())
            .cursor_pointer()
            .hover(|style| style.bg(rgb(0x2c2c31)))
            .child(glyph(Glyph::Close, 11.0, 0xd1d1d6))
            .on_click(cx.listener(|offer, _, window, cx| offer.close(window, cx)));
        let hidden = CORNER + if self.still { 0.0 } else { SLIDE };
        let content = div()
            .relative()
            .ml(px(CORNER))
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .flex_none()
            .child(card)
            .when(self.hovered, |content| content.child(close));
        div()
            .id("meeting-offer")
            .size_full()
            .flex()
            .flex_col()
            .child(fade(content, self.closing, hidden, CORNER))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_call_is_titled_by_its_name() {
        let (title, detail) = headline("Weekly sync", MeetingSource::GoogleMeet);
        assert_eq!(title, "Weekly sync");
        assert_eq!(detail, "Google Meet \u{b7} Meeting detected");
    }

    #[test]
    fn a_call_without_a_name_says_what_happened() {
        for title in ["Google Meet meeting", "Google Meet", ""] {
            let (title, detail) = headline(title, MeetingSource::GoogleMeet);
            assert_eq!(title, "Meeting detected");
            assert_eq!(detail, "Google Meet");
        }
    }
}
