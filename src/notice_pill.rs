//! The window a notice (`notice.rs`) shows in: a small pill that drops in under the menu bar,
//! in the middle of the screen with the pointer. It closes by itself or when clicked.

use std::time::Duration;

use gpui::{
    App, Context, FontWeight, IntoElement, Render, Timer, Window, WindowHandle, div, prelude::*, px,
};

use crate::app_settings::{IndicatorAlignment, IndicatorPosition};
use crate::desktop_ui::rgb;
use crate::notice::Notice;
use crate::popup_window::{
    PointerScreen, SLIDE, background, drop_system_shadow, fade, motion_is_reduced,
    remove_after_fade,
};

/// Between the menu bar and the pill.
const TOP_GAP: f32 = 8.0;
/// Room for the dictation indicator when it also sits at the top centre.
const INDICATOR_ROOM: f32 = 52.0;
const ICON: f32 = 32.0;
const PADDING: f32 = 8.0;
const ICON_GAP: f32 = 10.0;
const RIGHT_PADDING: f32 = 20.0;
const MAX_TEXT_WIDTH: f32 = 380.0;
const MAX_BODY_LINES: usize = 3;
const TITLE_SIZE: f32 = 13.0;
const TITLE_LINE: f32 = 17.0;
const BODY_SIZE: f32 = 11.5;
const BODY_LINE: f32 = 15.0;
/// Half the height of a pill with one line under the title.
const RADIUS: f32 = 24.0;

const SHORT_STAY: Duration = Duration::from_secs(6);
/// For notices about text or recordings that need the owner to do something.
const LONG_STAY: Duration = Duration::from_secs(10);

/// The size of the pill's text: its width, and the lines under the title.
fn text_size(title: f32, body: f32) -> (f32, usize) {
    let widest = title.max(body).ceil() + 1.0;
    if widest <= MAX_TEXT_WIDTH {
        return (widest, 1);
    }
    // Lines break between words, so they hold a little less than their full width.
    let lines = (body * 1.08 / MAX_TEXT_WIDTH).ceil() as usize;
    (MAX_TEXT_WIDTH, lines.clamp(1, MAX_BODY_LINES))
}

/// The width of `text` on one line in the system font.
fn line_width(text: &str, size: f32, semibold: bool) -> f32 {
    use objc2_app_kit::{
        NSFont, NSFontAttributeName, NSFontWeightRegular, NSFontWeightSemibold, NSStringDrawing,
    };
    use objc2_foundation::{NSDictionary, NSString};

    // SAFETY: The weights and the attribute name are AppKit constants, and the one attribute
    // has the type AppKit documents for it.
    unsafe {
        let weight = if semibold {
            NSFontWeightSemibold
        } else {
            NSFontWeightRegular
        };
        let font = NSFont::systemFontOfSize_weight(f64::from(size), weight);
        let font: &objc2::runtime::AnyObject = &font;
        let attributes = NSDictionary::from_slices(&[NSFontAttributeName], &[font]);
        NSString::from_str(text)
            .sizeWithAttributes(Some(&attributes))
            .width as f32
    }
}

pub fn open(notice: Notice, cx: &mut App) -> gpui::Result<WindowHandle<NoticePill>> {
    let (text_width, body_lines) = text_size(
        line_width(notice.title, TITLE_SIZE, true),
        line_width(&notice.body, BODY_SIZE, false),
    );
    let width = PADDING + ICON + ICON_GAP + text_width + RIGHT_PADDING;
    let height = TITLE_LINE + BODY_LINE * body_lines as f32 + 2.0 * PADDING;

    let beside_indicator = crate::app_settings::indicator_position() == IndicatorPosition::Top
        && crate::app_settings::indicator_alignment() == IndicatorAlignment::Center;
    let indicator = if beside_indicator {
        INDICATOR_ROOM
    } else {
        0.0
    };
    let screen = PointerScreen::find(cx);
    // The window is exactly as wide as the pill, so it never catches clicks beside it.
    let options = screen.window(
        (screen.width - width) / 2.0,
        screen.menu_bar + TOP_GAP + indicator - SLIDE,
        width,
        height + SLIDE,
    );
    cx.open_window(options, |window, cx| {
        cx.new(|cx| {
            let stay = if notice.important {
                LONG_STAY
            } else {
                SHORT_STAY
            };
            cx.spawn_in(window, async move |pill, cx| {
                Timer::after(stay).await;
                let _ = pill.update_in(cx, |pill: &mut NoticePill, window, cx| {
                    pill.close(window, cx)
                });
            })
            .detach();
            drop_system_shadow();
            NoticePill {
                notice,
                height,
                body_lines,
                still: motion_is_reduced(),
                closing: false,
            }
        })
    })
}

pub struct NoticePill {
    notice: Notice,
    height: f32,
    body_lines: usize,
    /// Fade only, for people who turned on Reduce motion.
    still: bool,
    closing: bool,
}

impl NoticePill {
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.closing = true;
        cx.notify();
        remove_after_fade(window, cx);
    }
}

impl Render for NoticePill {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::desktop_ui::apply_theme(crate::app_settings::color_theme(), window.appearance());
        let pill = div()
            .id("notice")
            .w_full()
            .h(px(self.height))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(ICON_GAP))
            .pl(px(PADDING))
            .pr(px(RIGHT_PADDING - 2.0))
            .bg(background())
            .rounded(px(RADIUS))
            .cursor_pointer()
            .on_click(cx.listener(|pill, _, window, cx| pill.close(window, cx)))
            .child(
                div()
                    .size(px(ICON))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(rgb(0x2c2c31))
                    .child(crate::desktop_ui::glyph(self.notice.icon, 16.0, 0xd1d1d6)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_size(px(TITLE_SIZE))
                            .line_height(px(TITLE_LINE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xf5f5f7))
                            .child(self.notice.title),
                    )
                    .child(
                        div()
                            .text_size(px(BODY_SIZE))
                            .line_height(px(BODY_LINE))
                            .text_color(rgb(0xa1a1a6))
                            .line_clamp(self.body_lines)
                            .child(self.notice.body.clone()),
                    ),
            );
        let hidden = if self.still { SLIDE } else { 0.0 };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(fade(pill, self.closing, hidden, SLIDE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_notice_is_as_wide_as_its_longest_line() {
        assert_eq!(text_size(180.0, 150.2), (181.0, 1));
        assert_eq!(text_size(120.0, 300.4), (302.0, 1));
    }

    #[test]
    fn a_long_notice_wraps_and_stays_small() {
        assert_eq!(text_size(120.0, 390.0), (MAX_TEXT_WIDTH, 2));
        // Just under two full lines still needs a third: words don't fill a line.
        assert_eq!(text_size(120.0, 740.0), (MAX_TEXT_WIDTH, 3));
        assert_eq!(text_size(120.0, 5_000.0), (MAX_TEXT_WIDTH, MAX_BODY_LINES));
    }
}
