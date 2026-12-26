//! Shows typing suggestions. The next words are drawn as grey text right at the caret, in the
//! field's own font and inside its edges, so they look like part of the text box
//! ([`InlineSpot`]). Grammar fixes, messages and fields that don't say where their caret is use
//! a small panel next to it. Plain AppKit, like the recording indicator: it never takes focus
//! and ignores the mouse.

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing, NSBackingStoreType, NSColor, NSEvent, NSFont,
    NSFontAttributeName, NSLineBreakMode, NSPanel, NSScreen, NSStatusWindowLevel, NSTextField,
    NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSPoint, NSRect, NSSize, NSString};

use crate::accessibility::{FocusedText, ScreenRect};
use crate::typing::SuggestionKind;

const PADDING_X: f64 = 10.0;
const PADDING_Y: f64 = 5.0;
const FONT_SIZE: f64 = 13.0;
/// Space between the caret and the panel.
const CARET_GAP: f64 = 6.0;
const MAX_WIDTH: f64 = 420.0;

/// Font sizes accepted from an app; anything else is a zoomed page or a wrong answer.
const FONT_SIZES: std::ops::RangeInclusive<f64> = 8.0..=72.0;
/// A text line is about this much taller than its font size.
const LINE_TO_FONT: f64 = 1.2;
/// How far outside its field a caret may be (borders, rounding).
const FIELD_SLACK: f64 = 6.0;
/// At most this many lines are drawn at the caret.
const MAX_INLINE_LINES: usize = 4;
/// A label draws its text this far inside its frame.
const LABEL_INSET: f64 = 2.0;
/// How much of the text's own colour a suggestion has.
const GHOST_ALPHA: f64 = 0.45;

/// Where a suggestion goes when it is drawn as part of the text field. Screen points from
/// the top left of the main display.
#[derive(Clone, Debug, PartialEq)]
pub struct InlineSpot {
    caret: ScreenRect,
    /// Where the lines after the first one start.
    left: f64,
    right: f64,
    /// How many lines fit from the caret's line to the field's bottom.
    lines: usize,
    font_name: Option<String>,
    font_size: f64,
    color: Option<(f64, f64, f64)>,
}

impl InlineSpot {
    /// `None` when text can't be drawn at the caret: the app doesn't say where the caret or
    /// the field is, or there is other text after the caret than the start of `insertion`,
    /// which would be covered. (macOS predicts the end of a word after the caret itself.)
    pub fn new(focused: &FocusedText, insertion: &str) -> Option<Self> {
        let caret = focused.caret?;
        let look = &focused.look;
        let frame = look.frame?;
        let middle = caret.y + caret.height / 2.0;
        let inside = caret.x >= frame.x - FIELD_SLACK
            && caret.x <= frame.x + frame.width + FIELD_SLACK
            && middle >= frame.y - FIELD_SLACK
            && middle <= frame.y + frame.height + FIELD_SLACK;
        if !insertion.starts_with(&look.follows) || !inside || caret.height > 100.0 {
            return None;
        }
        let left = look
            .text_left
            .filter(|left| *left >= frame.x && *left <= frame.x + frame.width / 2.0)
            .unwrap_or(frame.x);
        // The same margin on the right as on the left.
        let right = frame.x + frame.width - (left - frame.x).min(40.0);
        let below = frame.y + frame.height + FIELD_SLACK / 2.0 - (caret.y + caret.height);
        let lines = 1 + (below / caret.height).floor().max(0.0) as usize;
        let (font_name, font_size) = match &look.font {
            Some((name, size)) if FONT_SIZES.contains(size) => (Some(name.clone()), *size),
            _ => (
                None,
                (caret.height / LINE_TO_FONT)
                    .round()
                    .clamp(*FONT_SIZES.start(), *FONT_SIZES.end()),
            ),
        };
        Some(Self {
            caret,
            left,
            right,
            lines: lines.min(MAX_INLINE_LINES),
            font_name,
            font_size,
            color: look.color,
        })
    }

    fn font(&self) -> Retained<NSFont> {
        self.font_name
            .as_ref()
            // Names with a dot are macOS's own interface fonts, which can't be asked for by name.
            .filter(|name| !name.starts_with('.'))
            .and_then(|name| NSFont::fontWithName_size(&NSString::from_str(name), self.font_size))
            .unwrap_or_else(|| NSFont::systemFontOfSize(self.font_size))
    }

    /// The part of `text` that fits, as lines. Joined and measured in the field's font.
    pub fn fit(&self, text: &str) -> Option<Fitted> {
        let font = self.font();
        self.fit_with(text, &|line| text_size(line, &font).width)
    }

    fn fit_with(&self, text: &str, width: &dyn Fn(&str) -> f64) -> Option<Fitted> {
        let mut lines = vec![String::new()];
        let mut shown = 0;
        for (index, piece) in text.split_inclusive(' ').enumerate() {
            let start = if lines.len() == 1 {
                self.caret.x
            } else {
                self.left
            };
            let line = lines.last_mut().expect("there is always a line");
            let longer = format!("{line}{piece}");
            if start + width(longer.trim_end()) <= self.right {
                *line = longer;
            } else if (index == 0 && !piece.trim().is_empty())
                || lines.len() >= self.lines
                || self.left + width(piece.trim_end()) > self.right
            {
                // The end of a word being typed can't move to the next line on its own.
                break;
            } else {
                lines.push(piece.to_string());
            }
            shown += piece.len();
        }
        let shown = text[..shown].trim_end();
        shown.chars().any(char::is_alphanumeric).then(|| Fitted {
            shown: shown.to_string(),
            lines,
        })
    }
}

/// A suggestion laid out in its field.
#[derive(Clone, Debug, PartialEq)]
pub struct Fitted {
    /// The part that is on screen: only this is typed by Tab.
    pub shown: String,
    pub lines: Vec<String>,
}

fn text_size(text: &str, font: &NSFont) -> NSSize {
    let text = NSString::from_str(text);
    // SAFETY: The attribute's value is a font, as its name asks for.
    let text = unsafe {
        NSAttributedString::new_with_attributes(
            &text,
            &NSDictionary::from_slices(&[NSFontAttributeName], &[font.as_ref()]),
        )
    };
    text.size()
}

pub struct TypingOverlay {
    panel: Retained<NSPanel>,
    label: Retained<NSTextField>,
    /// One label a line for text drawn at the caret.
    inline: Vec<Retained<NSTextField>>,
    shown: bool,
}

impl TypingOverlay {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(120.0, 28.0));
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
        let view = NSView::initWithFrame(mtm.alloc(), frame);
        view.setWantsLayer(true);
        let label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(FONT_SIZE)));
        label.setMaximumNumberOfLines(1);
        view.addSubview(&label);
        panel.setContentView(Some(&view));
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setOpaque(false);
        panel.setIgnoresMouseEvents(true);
        panel.setHasShadow(true);
        panel.setHidesOnDeactivate(false);
        panel.setCanHide(false);
        panel.setLevel(NSStatusWindowLevel);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::CanJoinAllApplications
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        unsafe { panel.setReleasedWhenClosed(false) };
        Self {
            panel,
            label,
            inline: Vec::new(),
            shown: false,
        }
    }

    /// Draws `lines` at the caret, with nothing around them.
    pub fn show_inline(&mut self, lines: &[String], spot: &InlineSpot, mtm: MainThreadMarker) {
        let Some(view) = self.panel.contentView() else {
            return;
        };
        self.label.setHidden(true);
        self.panel.setHasShadow(false);
        if let Some(layer) = view.layer() {
            layer.setBackgroundColor(None);
            layer.setBorderWidth(0.0);
            layer.setCornerRadius(0.0);
        }
        while self.inline.len() < lines.len() {
            let label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
            label.setMaximumNumberOfLines(1);
            view.addSubview(&label);
            self.inline.push(label);
        }
        let font = spot.font();
        // Without the text's colour, a grey that reads on light and dark.
        let color = match spot.color {
            Some((red, green, blue)) => color((red, green, blue, GHOST_ALPHA)),
            None => color((0.52, 0.52, 0.55, 1.0)),
        };
        let left = spot.left.min(spot.caret.x) - 4.0;
        // Room for letters that reach past the line above and below.
        let margin = spot.font_size;
        let width = spot.right - left + 8.0;
        let height = spot.caret.height * lines.len() as f64 + 2.0 * margin;
        view.setFrameSize(NSSize::new(width, height));
        for (index, label) in self.inline.iter().enumerate() {
            let Some(line) = lines.get(index) else {
                label.setHidden(true);
                continue;
            };
            label.setFont(Some(&font));
            label.setTextColor(Some(&color));
            label.setStringValue(&NSString::from_str(line));
            label.sizeToFit();
            let size = label.frame().size;
            let start = if index == 0 { spot.caret.x } else { spot.left };
            let line_middle = margin + spot.caret.height * (index as f64 + 0.5);
            label.setFrameOrigin(NSPoint::new(
                start - left - LABEL_INSET,
                height - line_middle - size.height / 2.0,
            ));
            label.setHidden(false);
        }
        let top = primary_height(mtm) - spot.caret.y + margin;
        self.panel.setFrame_display(
            NSRect::new(NSPoint::new(left, top - height), NSSize::new(width, height)),
            true,
        );
        if !self.shown {
            self.panel.orderFrontRegardless();
            self.shown = true;
        }
    }

    pub fn show(
        &mut self,
        text: &str,
        caret: Option<ScreenRect>,
        kind: SuggestionKind,
        mtm: MainThreadMarker,
    ) {
        for label in &self.inline {
            label.setHidden(true);
        }
        self.label.setHidden(false);
        self.panel.setHasShadow(true);
        self.apply_theme(kind);
        // A fix or a finished sentence can be long, so it wraps; a message stays on one line.
        let (shown, lines) = match kind {
            SuggestionKind::Fix => (format!("Fix: {text}  \u{21e5}"), 3),
            SuggestionKind::Finish => (format!("{text}  \u{21e5}"), 3),
            SuggestionKind::Note => (text.to_string(), 1),
        };
        self.label.setStringValue(&NSString::from_str(&shown));
        self.label.setMaximumNumberOfLines(lines);
        self.label.setLineBreakMode(if lines > 1 {
            NSLineBreakMode::ByWordWrapping
        } else {
            NSLineBreakMode::ByTruncatingTail
        });
        let text_width = MAX_WIDTH - 2.0 * PADDING_X;
        self.label.setPreferredMaxLayoutWidth(text_width);
        let fitted = self.label.sizeThatFits(NSSize::new(text_width, 400.0));
        self.label.setFrameSize(NSSize::new(
            fitted.width.min(text_width).ceil(),
            fitted.height.ceil(),
        ));
        let label_frame = self.label.frame();
        let width = (label_frame.size.width + 2.0 * PADDING_X).min(MAX_WIDTH);
        let height = label_frame.size.height + 2.0 * PADDING_Y;
        self.label
            .setFrameOrigin(NSPoint::new(PADDING_X, PADDING_Y));
        if let Some(view) = self.panel.contentView() {
            view.setFrameSize(NSSize::new(width, height));
            if let Some(layer) = view.layer() {
                layer.setCornerRadius(8.0);
                layer.setMasksToBounds(true);
            }
        }
        let top_left = self.top_left(caret, width, height, mtm);
        self.panel
            .setFrame_display(NSRect::new(top_left, NSSize::new(width, height)), false);
        // setFrame places the bottom-left corner; move so top_left is the top edge.
        self.panel.setFrameTopLeftPoint(top_left);
        if !self.shown {
            self.panel.orderFrontRegardless();
            self.shown = true;
        }
    }

    pub fn hide(&mut self) {
        if self.shown {
            self.panel.orderOut(None);
            self.shown = false;
        }
    }

    /// Below the caret (above it near the bottom of the screen), kept on the screen the
    /// caret is on. Without caret bounds, next to the mouse pointer.
    fn top_left(
        &self,
        caret: Option<ScreenRect>,
        width: f64,
        height: f64,
        mtm: MainThreadMarker,
    ) -> NSPoint {
        let screens = NSScreen::screens(mtm);
        let primary_height = primary_height(mtm);
        let (anchor_x, anchor_top, anchor_bottom) = match caret {
            // Accessibility measures from the top-left of the main display; AppKit from
            // its bottom-left.
            Some(rect) => (
                rect.x,
                primary_height - rect.y,
                primary_height - (rect.y + rect.height),
            ),
            None => {
                let pointer = NSEvent::mouseLocation();
                (pointer.x + 12.0, pointer.y + 4.0, pointer.y - 16.0)
            }
        };
        let screen = screens
            .iter()
            .find(|screen| {
                let frame = screen.frame();
                anchor_x >= frame.origin.x
                    && anchor_x < frame.origin.x + frame.size.width
                    && anchor_bottom >= frame.origin.y
                    && anchor_bottom < frame.origin.y + frame.size.height
            })
            .or_else(|| screens.iter().next());
        let Some(screen) = screen else {
            return NSPoint::new(anchor_x, anchor_bottom - CARET_GAP);
        };
        let visible = screen.visibleFrame();
        let mut top = anchor_bottom - CARET_GAP;
        if top - height < visible.origin.y {
            top = anchor_top + CARET_GAP + height;
        }
        let max_x = visible.origin.x + visible.size.width - width - 4.0;
        let x = anchor_x.min(max_x).max(visible.origin.x + 4.0);
        NSPoint::new(x, top)
    }

    fn apply_theme(&self, kind: SuggestionKind) {
        let light = crate::desktop_ui::is_light();
        let (background, border, mut text) = if light {
            (
                (0.98, 0.98, 0.98, 0.97),
                (0.78, 0.78, 0.80, 1.0),
                (0.30, 0.30, 0.33, 1.0),
            )
        } else {
            (
                (0.12, 0.12, 0.13, 0.96),
                (0.26, 0.26, 0.29, 1.0),
                (0.80, 0.80, 0.83, 1.0),
            )
        };
        // A fix is something to read, so it is brighter than a grey suggestion.
        if kind == SuggestionKind::Fix {
            text = if light {
                (0.10, 0.10, 0.12, 1.0)
            } else {
                (0.95, 0.95, 0.97, 1.0)
            };
        }
        self.label.setTextColor(Some(&color(text)));
        if let Some(view) = self.panel.contentView()
            && let Some(layer) = view.layer()
        {
            layer.setBackgroundColor(Some(&color(background).CGColor()));
            layer.setBorderColor(Some(&color(border).CGColor()));
            layer.setBorderWidth(1.0);
        }
    }
}

/// AppKit measures from the bottom of the main display, Accessibility from its top.
fn primary_height(mtm: MainThreadMarker) -> f64 {
    NSScreen::screens(mtm)
        .iter()
        .next()
        .map_or(0.0, |screen| screen.frame().size.height)
}

fn color((red, green, blue, alpha): (f64, f64, f64, f64)) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, alpha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accessibility::FieldLook;

    /// A field 300 wide and 60 high whose text starts 10 in, with the caret at `x` on the
    /// first of three lines.
    fn focused(x: f64) -> FocusedText {
        FocusedText {
            caret: Some(ScreenRect {
                x,
                y: 100.0,
                width: 1.0,
                height: 20.0,
            }),
            look: FieldLook {
                multiline: true,
                frame: Some(ScreenRect {
                    x: 0.0,
                    y: 100.0,
                    width: 300.0,
                    height: 60.0,
                }),
                text_left: Some(10.0),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// Every letter is ten wide.
    fn fit(focused: &FocusedText, text: &str) -> Option<Fitted> {
        InlineSpot::new(focused, text)?.fit_with(text, &|line| line.chars().count() as f64 * 10.0)
    }

    #[test]
    fn a_suggestion_wraps_inside_the_field() {
        let fitted = fit(&focused(200.0), " report when it is ready").unwrap();
        assert_eq!(fitted.lines, vec![" report ", "when it is ready"]);
        assert_eq!(fitted.shown, " report when it is ready");
    }

    #[test]
    fn only_what_fits_is_shown_and_typed() {
        let mut one_line = focused(200.0);
        one_line.look.frame.as_mut().unwrap().height = 20.0;
        let fitted = fit(&one_line, " report when it is ready").unwrap();
        assert_eq!(fitted.lines, vec![" report "]);
        assert_eq!(fitted.shown, " report");
        // The rest of a word that doesn't fit isn't moved away from its start.
        assert_eq!(fit(&focused(270.0), "ort when it is ready"), None);
    }

    #[test]
    fn nothing_is_drawn_over_text_or_outside_the_field() {
        let mut middle = focused(100.0);
        middle.look.follows = "ck it".into();
        assert_eq!(InlineSpot::new(&middle, "ck the file"), None);
        assert_eq!(InlineSpot::new(&focused(900.0), "ck"), None);
        // macOS's own prediction of the same word.
        middle.look.follows = "ck".into();
        assert!(InlineSpot::new(&middle, "ck the file").is_some());
        let mut unknown = focused(100.0);
        unknown.caret = None;
        assert_eq!(InlineSpot::new(&unknown, "ck"), None);
    }
}
