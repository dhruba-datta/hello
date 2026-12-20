use gpui::{
    AnyElement, AnyView, App, Context, Div, ElementId, FontWeight, IntoElement, Rgba, SharedString,
    Stateful, Window, WindowAppearance, div, prelude::*, px,
};

use gpui::{Image, ImageFormat, img};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::app_settings::ColorTheme;

/// Whether the light palette is active. Every color in the UI is written in the dark
/// palette and drawn through [`rgb`], [`rgba`] or [`tone`], which swap in its light
/// counterpart while this is set.
static LIGHT: AtomicBool = AtomicBool::new(false);

/// The Mac's accent colour (System Settings → Appearance), as 0xRRGGBB. Every accent in
/// the UI is written as [`ACCENT`] and its tints, and drawn in this colour instead.
static SYSTEM_ACCENT: AtomicU32 = AtomicU32::new(ACCENT);

/// Resolves the user's theme against the system appearance; call before rendering.
pub(crate) fn apply_theme(theme: ColorTheme, system: WindowAppearance) {
    let light = match theme {
        ColorTheme::Light => true,
        ColorTheme::Dark => false,
        ColorTheme::Auto => matches!(
            system,
            WindowAppearance::Light | WindowAppearance::VibrantLight
        ),
    };
    LIGHT.store(light, Ordering::Relaxed);
    if let Some(accent) = system_accent() {
        SYSTEM_ACCENT.store(accent, Ordering::Relaxed);
    }
}

/// The user's accent colour, read fresh so a change in System Settings shows at the next
/// redraw.
#[cfg(target_os = "macos")]
fn system_accent() -> Option<u32> {
    use objc2_app_kit::{NSColor, NSColorSpace};
    let color =
        NSColor::controlAccentColor().colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
    let channel = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    Some(
        (channel(color.redComponent()) << 16)
            | (channel(color.greenComponent()) << 8)
            | channel(color.blueComponent()),
    )
}

/// Mixes two 0xRRGGBB colours: `amount` 0 is `from`, 1 is `to`.
fn mix_hex(from: u32, to: u32, amount: f32) -> u32 {
    let channel = |shift: u32| {
        let (a, b) = (
            ((from >> shift) & 0xff) as f32,
            ((to >> shift) & 0xff) as f32,
        );
        ((a + (b - a) * amount).round() as u32).min(0xff) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// The accent colour and the tints made from it, in the active theme. `None` for every
/// colour that is not an accent.
fn accent_variant(hex: u32) -> Option<u32> {
    accent_variant_for(hex, SYSTEM_ACCENT.load(Ordering::Relaxed), is_light())
}

fn accent_variant_for(hex: u32, accent: u32, light: bool) -> Option<u32> {
    // The surfaces the accent tints are laid over: cards and recessed wells.
    let (surface, canvas) = if light {
        (0xffffff, 0xf5f5f7)
    } else {
        (0x242427, 0x18181b)
    };
    Some(match hex {
        ACCENT | 0x3b5cf6 => accent,
        // Accent text and small marks need more contrast than a fill.
        ACCENT_SOFT => {
            if light {
                mix_hex(accent, 0x000000, 0.15)
            } else {
                mix_hex(accent, 0xffffff, 0.35)
            }
        }
        // Accent-tinted panels: selected tiles, notes and banners.
        0x1a2a44 => mix_hex(surface, accent, if light { 0.12 } else { 0.2 }),
        0x1f2a3d => mix_hex(surface, accent, if light { 0.07 } else { 0.1 }),
        0x1b2c47 => mix_hex(surface, accent, if light { 0.16 } else { 0.24 }),
        0x0e1522 => mix_hex(canvas, accent, 0.08),
        _ => return None,
    })
}

pub(crate) fn is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// An opaque color (0xRRGGBB) in the active theme.
pub(crate) fn rgb(hex: u32) -> Rgba {
    gpui::rgb(themed(hex))
}

/// A color with alpha (0xRRGGBBAA) in the active theme. Translucent white, which
/// lightens a dark surface, becomes translucent black on a light one.
pub(crate) fn rgba(hex: u32) -> Rgba {
    let (color, alpha) = (hex >> 8, hex & 0xff);
    let color = if is_light() && color == 0xffffff && alpha < 0xff {
        0x000000
    } else {
        themed(color)
    };
    gpui::rgba((color << 8) | alpha)
}

fn themed(hex: u32) -> u32 {
    if let Some(accent) = accent_variant(hex) {
        accent
    } else if is_light() {
        light_variant(hex)
    } else {
        hex
    }
}

/// The light-palette counterpart of a dark-palette color. Named colors map by hand;
/// other grays mirror around the middle; accents and tints stay as they are.
pub(crate) fn light_variant(hex: u32) -> u32 {
    match hex {
        // Backgrounds: window, sidebar, sheets.
        0x1c1c1e => 0xf5f5f7,
        0x151517 => 0xf4f4f6,
        0x222225 => 0xffffff,
        0x161618 => 0xfbfbfc,
        0x343439 => 0xe4e4e9,
        0x29292e => 0xeeeef2,
        0x19191c => 0xf4f4f7,
        0x22212f => 0xf0f0f5,
        0x18181b => 0xe9e9ee,
        0x1f1f22 => 0xfafafc,
        0x111113 => 0xe6e6eb,
        0x1d1d21 => 0xf3f3f6,
        0x09090a => 0xdedee3,
        // Cards, rows and their states.
        0x242427 | 0x1f1f23 => 0xffffff,
        0x2c2c30 | 0x2c2c2f => 0xf2f2f5,
        0x2a2a2f => 0xededf1,
        0x36363c => 0xe5e5ea,
        0x303036 => 0xe6e6eb,
        0x37373d => 0xdedee4,
        0x323238 => 0xdedee3,
        0x2f2f36 => 0xdcdce3,
        // Buttons and chips, which also sit straight on the page.
        0x2c2c31 | 0x2b2b30 => 0xe5e5ea,
        0x3b3b44 => 0xcdcdd6,
        0x25252b => 0xe3e3e9,
        // Tinted surfaces.
        0x1a2a44 => 0xe3eefc,
        0x1f2a3d => 0xe7effb,
        0x1b2c47 => 0xdce8fb,
        0x0e1522 => 0xeef3fb,
        0x15291b => 0xe2f5e7,
        0x2a5a3a => 0xcdebd6,
        0x2e1718 => 0xfde9e9,
        0x6b2a2c => 0xefb3b1,
        // Text.
        0xf5f5f7 => 0x1d1d1f,
        0xd1d1d6 => 0x3a3a3c,
        0x98989d => 0x6e6e73,
        0x8e8e96 => 0x6e6e78,
        0x6e6e73 => 0x8e8e93,
        // Accents that need more contrast on white.
        0x64b0ff => 0x0a6ed1,
        0x30d158 => 0x1f9d48,
        0xff6961 => 0xd70015,
        _ => mirrored_gray(hex),
    }
}

/// Mirrors a near-neutral gray: dark fills become light fills (raised ones a touch
/// darker, like macOS), light text becomes dark text. Colors pass through.
fn mirrored_gray(hex: u32) -> u32 {
    let channels = [(hex >> 16) & 0xff, (hex >> 8) & 0xff, hex & 0xff];
    let (low, high) = (
        *channels.iter().min().unwrap(),
        *channels.iter().max().unwrap(),
    );
    if high - low > 0x14 || hex == 0xffffff || hex == 0x000000 {
        return hex;
    }
    let level = if high <= 0x1c {
        0xf5 - (0x1c - high) * 2
    } else if high <= 0x24 {
        0xff
    } else if high < 0x70 {
        (0xff - (high - 0x24) * 6 / 5).max(0xc4)
    } else {
        (0xff + 0x08 - high).max(0x1d)
    };
    (level << 16) | (level << 8) | level
}

#[derive(Clone, Copy)]
pub(crate) enum NavigationIcon {
    Activity,
    Appearance,
    Commands,
    Dictionary,
    Snippets,
    Transforms,
    General,
    History,
    HudLab,
    Meetings,
    Home,
    Insights,
    Modes,
    Settings,
    Sounds,
    Typing,
    Account,
    Preferences,
    Help,
    Writing,
    Advanced,
}

impl NavigationIcon {
    /// Lucide line icons (ISC licence), 24-unit strokes.
    fn line_icon(self) -> &'static str {
        match self {
            // Pen on a line.
            Self::Writing => {
                r#"<path d="M13 21h8"/><path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/>"#
            }
            // Wrench.
            Self::Advanced => {
                r#"<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.106-3.105c.32-.322.863-.22.983.218a6 6 0 0 1-8.259 7.057l-7.91 7.91a1 1 0 0 1-2.999-3l7.91-7.91a6 6 0 0 1 7.057-8.259c.438.12.54.662.219.984z"/>"#
            }
            // Sliders.
            Self::General => {
                r#"<line x1="21" x2="14" y1="4" y2="4"/><line x1="10" x2="3" y1="4" y2="4"/><line x1="21" x2="12" y1="12" y2="12"/><line x1="8" x2="3" y1="12" y2="12"/><line x1="21" x2="16" y1="20" y2="20"/><line x1="12" x2="3" y1="20" y2="20"/><line x1="14" x2="14" y1="2" y2="6"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="16" x2="16" y1="18" y2="22"/>"#
            }
            // Microphone.
            Self::Settings => {
                r#"<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" x2="12" y1="19" y2="22"/>"#
            }
            // Contrast.
            Self::Appearance => {
                r#"<circle cx="12" cy="12" r="10"/><path d="M12 18a6 6 0 0 0 0-12v12z"/>"#
            }
            // Volume.
            Self::Sounds => {
                r#"<path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"/><path d="M16 9a5 5 0 0 1 0 6"/><path d="M19.364 18.364a9 9 0 0 0 0-12.728"/>"#
            }
            // Layers.
            Self::Modes => {
                r#"<path d="M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z"/><path d="M2 12a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 12"/><path d="M2 17a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 17"/>"#
            }
            // Terminal.
            Self::Commands => {
                r#"<path d="m7 11 2-2-2-2"/><path d="M11 13h4"/><rect width="18" height="18" x="3" y="3" rx="2" ry="2"/>"#
            }
            // Keyboard.
            Self::Typing => {
                r#"<path d="M10 8h.01"/><path d="M12 12h.01"/><path d="M14 8h.01"/><path d="M16 12h.01"/><path d="M18 8h.01"/><path d="M6 8h.01"/><path d="M7 16h10"/><path d="M8 12h.01"/><rect width="20" height="16" x="2" y="4" rx="2"/>"#
            }
            // Sparkles.
            Self::Transforms => {
                r#"<path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z"/><path d="M20 3v4"/><path d="M22 5h-4"/>"#
            }
            // Speech bubble with text.
            Self::Snippets => {
                r#"<path d="M22 17a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 21.286V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2z"/><path d="M7 11h10"/><path d="M7 15h6"/><path d="M7 7h8"/>"#
            }
            // Book with a letter.
            Self::Dictionary => {
                r#"<path d="M4 19.5v-15A2.5 2.5 0 0 1 6.5 2H19a1 1 0 0 1 1 1v18a1 1 0 0 1-1 1H6.5a1 1 0 0 1 0-5H20"/><path d="m8 13 4-7 4 7"/><path d="M9.1 11h5.7"/>"#
            }
            // Clock turning back.
            Self::History => {
                r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/><path d="M12 7v5l4 2"/>"#
            }
            // House with a step.
            Self::Home => {
                r#"<path d="M3 10a2 2 0 0 1 .709-1.528l7-5.999a2 2 0 0 1 2.582 0l7 5.999A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/><path d="M9 17h6"/>"#
            }
            // Rising bars.
            Self::Insights => r#"<path d="M5 21v-6"/><path d="M12 21V9"/><path d="M19 21V3"/>"#,
            // Notebook with a pen.
            Self::Meetings => {
                r#"<path d="M13.4 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-7.4"/><path d="M2 6h4"/><path d="M2 10h4"/><path d="M2 14h4"/><path d="M2 18h4"/><path d="M21.378 5.626a1 1 0 1 0-3.004-3.004l-5.01 5.012a2 2 0 0 0-.506.854l-.837 2.87a.5.5 0 0 0 .62.62l2.87-.837a2 2 0 0 0 .854-.506z"/>"#
            }
            // Person in a circle.
            Self::Account => {
                r#"<circle cx="12" cy="12" r="10"/><circle cx="12" cy="10" r="3"/><path d="M7 20.662V19a2 2 0 0 1 2-2h6a2 2 0 0 1 2 2v1.662"/>"#
            }
            // Circle with a question mark.
            Self::Help => {
                r#"<circle cx="12" cy="12" r="10"/><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3"/><path d="M12 17h.01"/>"#
            }
            // Gear.
            Self::Preferences => {
                r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>"#
            }
            // Pulse line.
            Self::Activity => {
                r#"<path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"/>"#
            }
            // Flask.
            Self::HudLab => {
                r#"<path d="M14 2v6a2 2 0 0 0 .245.96l5.51 10.08A2 2 0 0 1 18 22H6a2 2 0 0 1-1.755-2.96l5.51-10.08A2 2 0 0 0 10 8V2"/><path d="M6.453 15h11.094"/><path d="M8.5 2h7"/>"#
            }
        }
    }
}

/// A thin one-colour line icon, drawn in the current text colour. Rendered from SVG at
/// 4x its 24-unit grid so the strokes stay crisp on Retina displays.
pub(crate) fn navigation_icon(icon: NavigationIcon, selected: bool) -> AnyElement {
    line_icon(icon.line_icon(), 17.0, if selected { TEXT } else { MUTED })
}

/// The toolkit draws an SVG image with its red and blue swapped, so they are swapped here too.
const fn svg_color(color: u32) -> u32 {
    ((color & 0xff) << 16) | (color & 0xff00) | (color >> 16)
}

/// The one way every icon in the app is drawn, so they all share a stroke.
fn line_icon(paths: &str, size: f32, color: u32) -> AnyElement {
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 24 24" fill="none" stroke="#{color:06x}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">{paths}</svg>"##,
        color = svg_color(themed(color))
    );
    img(Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        svg.into_bytes(),
    )))
    .size(px(size))
    .flex_none()
    .into_any_element()
}

/// The raised sidebar panel, and the room it takes with the gap around it.
pub(crate) const SIDEBAR_PANEL_WIDTH: f32 = 208.0;
pub(crate) const SIDEBAR_GAP: f32 = 8.0;
pub(crate) const SIDEBAR_WIDTH: f32 = SIDEBAR_PANEL_WIDTH + 2.0 * SIDEBAR_GAP;

/// A color with alpha (0xRRGGBBAA). Fills inside cards are translucent white
/// so they layer over whatever solid surface holds them. Draw with [`tone`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tone(pub(crate) u32);

pub(crate) fn tone(tone: Tone) -> Rgba {
    rgba(tone.0)
}

/// The window itself. Pages sit flat on it; the sidebar is a raised panel above it.
pub(crate) const WINDOW: Tone = Tone(0x151517ff);
const SIDEBAR_PANEL: Tone = Tone(0x222225ff);
/// The page side of the Settings sheet.
pub(crate) const CONTENT: Tone = Tone(0x161618ff);
/// A recessed list column inside a sheet.
pub(crate) const SIDEBAR: Tone = Tone(0x19191cff);
/// The chosen row of the sidebar, and a row under the pointer.
pub(crate) const NAV_SELECTED: u32 = 0x343439;
pub(crate) const NAV_HOVER: u32 = 0x29292e;
/// Modal sheets such as the model picker: solid so nothing bleeds through.
pub(crate) const SHEET: u32 = 0x1f1f22;
/// Recessed wells for controls inside cards.
pub(crate) const CANVAS: Tone = Tone(0x18181bff);
/// Grouped cards. Every surface is opaque so nothing behind shows through.
pub(crate) const SURFACE: Tone = Tone(0x1f1f23ff);
pub(crate) const SURFACE_HOVER: Tone = Tone(0x2c2c30ff);
pub(crate) const SURFACE_SELECTED: Tone = Tone(0x36363cff);
const SEGMENTED_ITEM_HOVER: Tone = Tone(0x2a2a2fff);
pub(crate) const LINE: Tone = Tone(0x323238ff);
pub(crate) const ACCENT_SURFACE: Tone = Tone(0x1a2a44ff);
/// Menus and pickers float above content, so they stay opaque for legibility.
pub(crate) const POPOVER: u32 = 0x2c2c2f;
pub(crate) const ACCENT: u32 = 0x0a84ff;
/// Text on an accent fill; white in both themes.
pub(crate) const ON_ACCENT: u32 = 0xffffff;
pub(crate) const ACCENT_SOFT: u32 = 0x64b0ff;
pub(crate) const POSITIVE: u32 = 0x30d158;
pub(crate) const POSITIVE_SURFACE: u32 = 0x15291b;
pub(crate) const TEXT: u32 = 0xf5f5f7;
pub(crate) const TEXT_SOFT: u32 = 0xd1d1d6;
pub(crate) const MUTED: u32 = 0x98989d;
pub(crate) const FAINT: u32 = 0x6e6e73;
pub(crate) const NEGATIVE: u32 = 0xff6961;
pub(crate) const DANGER_SURFACE: u32 = 0x2e1718;
pub(crate) const DANGER_BORDER: u32 = 0x6b2a2c;

pub(crate) const CONTROL_HEIGHT: f32 = 32.0;
pub(crate) const TEXT_INPUT_HEIGHT: f32 = 34.0;
pub(crate) const MULTILINE_INPUT_HEIGHT: f32 = 76.0;
pub(crate) const PANEL_RADIUS: f32 = 12.0;
pub(crate) const COMPACT_PANEL_HEADER_HEIGHT: f32 = 38.0;
pub(crate) const SECTION_GAP: f32 = 8.0;

pub(crate) fn window_frame() -> Div {
    div()
        .size_full()
        .relative()
        .overflow_hidden()
        .flex()
        .bg(tone(WINDOW))
        .text_color(rgb(TEXT))
}

/// The sidebar: a raised, rounded panel with the window buttons at its top.
pub(crate) fn sidebar_frame() -> Div {
    div()
        .flex_none()
        .rounded(px(14.0))
        .border_1()
        .border_color(tone(LINE))
        .bg(tone(SIDEBAR_PANEL))
        .shadow_md()
}

/// One plain row of the sidebar: a thin icon and the page name, with a quiet fill when
/// selected.
pub(crate) fn navigation_item(icon: NavigationIcon, selected: bool) -> Div {
    div()
        .h(px(30.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(9.0))
        .rounded(px(7.0))
        .text_size(px(13.0))
        .font_weight(if selected {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(rgb(TEXT))
        .when(selected, |item| item.bg(rgb(NAV_SELECTED)))
        .when(!selected, |item| item.hover(|item| item.bg(rgb(NAV_HOVER))))
        .child(navigation_icon(icon, selected))
}

/// A square button with only an icon, for the bottom of the sidebar. Give it a [`hint`], since
/// it has no label.
pub(crate) fn sidebar_icon_button(icon: NavigationIcon, selected: bool) -> Div {
    div()
        .size(px(30.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .when(selected, |button| button.bg(rgb(NAV_SELECTED)))
        .when(!selected, |button| {
            button.hover(|button| button.bg(rgb(NAV_HOVER)))
        })
        .child(navigation_icon(icon, selected))
}

/// The small label shown when the pointer rests on a button that has only an icon.
struct Hint(SharedString);

impl Render for Hint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "hint".into())
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(tone(LINE))
            .bg(rgb(POPOVER))
            .text_size(px(12.0))
            .text_color(rgb(TEXT))
            .child(self.0.clone())
    }
}

/// Pass to `tooltip` to name a button that has only an icon.
pub(crate) fn hint(label: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |_, cx| cx.new(|_| Hint(label.into())).into()
}

/// [`hint`] with text made at run time, such as a day's counts in a calendar.
pub(crate) fn hint_text(
    label: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let label: SharedString = label.into();
    move |_, cx| {
        let label = label.clone();
        cx.new(|_| Hint(label)).into()
    }
}

/// A row of a full-width list card: thin lines between rows, and the card's round corners on
/// its first and last row.
pub(crate) fn page_row(first: bool, last: bool) -> Div {
    div()
        .w_full()
        .px(px(18.0))
        .py(px(13.0))
        .flex()
        .items_center()
        .gap(px(14.0))
        .cursor_pointer()
        .when(!first, |row| row.border_t_1().border_color(tone(LINE)))
        .map(|row| round_row(row, first, last))
        .hover(|row| row.bg(rgb(NAV_HOVER)))
}

/// Gives the first and last row of a card the card's corners, so a fill doesn't poke out.
pub(crate) fn round_row<E: Styled>(row: E, first: bool, last: bool) -> E {
    let radius = px(PANEL_RADIUS - 1.0);
    let row = if first { row.rounded_t(radius) } else { row };
    if last { row.rounded_b(radius) } else { row }
}

/// The one content width every pane is bounded to. Headers and bodies share
/// it; panes must not introduce their own content widths.
pub(crate) const PANE_CONTENT_WIDTH: f32 = 880.0;

/// The one fixed list-column width every list+detail pane uses.
pub(crate) const PANE_LIST_WIDTH: f32 = 320.0;

/// The one list column of a list+detail pane: fixed to [`PANE_LIST_WIDTH`],
/// scrolling, with the pane's empty notice and load error ahead of its rows.
/// Callers decide when `empty` applies and append their rows.
pub(crate) fn pane_list(
    id: impl Into<ElementId>,
    empty: Option<&'static str>,
    error_title: &'static str,
    error: Option<String>,
) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(PANE_LIST_WIDTH))
        .h_full()
        .flex_none()
        .overflow_y_scroll()
        .when_some(empty, |list, message| list.child(empty_message(message)))
        .when_some(error, |list, error| {
            list.child(error_message(error_title, error))
        })
}

const LIST_ROW_SELECTED: Tone = Tone(0x303036ff);
const LIST_ROW_SELECTED_HOVER: Tone = Tone(0x37373dff);

/// A rounded, selectable row inside a list column.
pub(crate) fn list_row(selected: bool) -> Div {
    div()
        .w_full()
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_1()
        .rounded(px(8.0))
        .when(selected, |row| {
            row.bg(tone(LIST_ROW_SELECTED))
                .hover(|row| row.bg(tone(LIST_ROW_SELECTED_HOVER)))
        })
        .when(!selected, |row| {
            row.hover(|row| row.bg(tone(SURFACE_HOVER)))
        })
}

pub(crate) fn pane_header(title: &'static str) -> AnyElement {
    pane_header_with_action(title, None)
}

/// The one pane header: title left, optional action right, bounded to
/// [`PANE_CONTENT_WIDTH`] like the body below it.
pub(crate) fn pane_header_with_action(
    title: &'static str,
    action: Option<AnyElement>,
) -> AnyElement {
    div()
        .h(px(70.0))
        .px_8()
        .flex_none()
        .flex()
        .justify_center()
        .child(
            div()
                .h_full()
                .w_full()
                .max_w(px(PANE_CONTENT_WIDTH))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(26.0))
                        .font_weight(FontWeight::BOLD)
                        .child(title),
                )
                .when_some(action, |header, action| header.child(action)),
        )
        .into_any_element()
}

/// The one pane body: fills the space under the header and centers its
/// children. Put the pane's content column inside [`pane_content`].
pub(crate) fn pane_body() -> Div {
    div()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .flex()
        .justify_center()
}

/// The one pane-header action button: a bordered 30-point chip. Every
/// clickable header action renders this.
pub(crate) fn header_button(label: impl IntoElement) -> Div {
    div()
        .h(px(28.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .rounded(px(8.0))
        .bg(rgb(0x2c2c31))
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(TEXT))
        .hover(|button| button.opacity(0.85))
        .child(label)
}

/// The one pane content column, bounded to [`PANE_CONTENT_WIDTH`].
pub(crate) fn pane_content() -> Div {
    div()
        .w_full()
        .max_w(px(PANE_CONTENT_WIDTH))
        .min_h(px(0.0))
        .flex()
        .flex_col()
}

pub(crate) fn section_label(label: &'static str) -> AnyElement {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(FAINT))
        .child(label)
        .into_any_element()
}

pub(crate) fn listener_status(
    status: impl IntoElement,
    device: impl IntoElement,
    active: bool,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .size(px(8.0))
                .flex_none()
                .rounded_full()
                .bg(if active { rgb(POSITIVE) } else { rgb(FAINT) }),
        )
        .child(
            div()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(TEXT_SOFT))
                        .child(status),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(rgb(FAINT))
                        .child(device),
                ),
        )
}

pub(crate) fn hotkey_keycaps(parts: Vec<String>, opacity: f32) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(3.0))
        .opacity(opacity)
        .children(parts.into_iter().map(|part| {
            let (side, label) = split_sided_keycap(&part);
            div()
                .min_w(px(34.0))
                .h(px(24.0))
                .px_2()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .border_1()
                .border_color(rgb(0x45454c))
                .bg(rgb(0x2e2e34))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(TEXT))
                .when_some(side, |keycap, side| {
                    keycap.child(
                        div()
                            .absolute()
                            .top(px(2.0))
                            .left(px(4.0))
                            .text_size(px(7.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(FAINT))
                            .child(side),
                    )
                })
                .child(label)
        }))
        .into_any_element()
}

fn split_sided_keycap(part: &str) -> (Option<&'static str>, String) {
    match part {
        "L⌃" => (Some("L"), "⌃".into()),
        "R⌃" => (Some("R"), "⌃".into()),
        "L⌥" => (Some("L"), "⌥".into()),
        "R⌥" => (Some("R"), "⌥".into()),
        "L⇧" => (Some("L"), "⇧".into()),
        "R⇧" => (Some("R"), "⇧".into()),
        "L⌘" => (Some("L"), "⌘".into()),
        "R⌘" => (Some("R"), "⌘".into()),
        _ => (None, part.to_string()),
    }
}

/// An Apple-style switch: a capsule track with a round knob.
pub(crate) fn toggle(position: f32) -> AnyElement {
    let color_position = position.clamp(0.0, 1.0);
    div()
        .w(px(36.0))
        .h(px(20.0))
        .p(px(2.0))
        .flex_none()
        .flex()
        .items_center()
        .rounded_full()
        .bg(mix_color(rgb(0x3a3a40), rgb(ACCENT), color_position))
        .child(
            div()
                .ml(px(16.0 * position.clamp(-0.04, 1.04)))
                .size(px(16.0))
                .rounded_full()
                .bg(rgb(0xffffff))
                .shadow(vec![gpui::BoxShadow {
                    color: gpui::hsla(0.0, 0.0, 0.0, 0.3),
                    offset: gpui::point(px(0.0), px(1.0)),
                    blur_radius: px(3.0),
                    spread_radius: px(0.0),
                }]),
        )
        .into_any_element()
}

/// A quiet section label: small capitals in the faint colour.
pub(crate) fn settings_section_label(label: &'static str) -> AnyElement {
    div()
        .pt(px(22.0))
        .pb(px(8.0))
        .px(px(2.0))
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(FAINT))
        .child(label.to_uppercase())
        .into_any_element()
}

pub(crate) fn settings_copy(title: &'static str, description: impl IntoElement) -> AnyElement {
    div()
        .debug_selector(|| "settings-copy".into())
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(MUTED))
                .child(description),
        )
        .into_any_element()
}

pub(crate) fn compact_button(label: impl IntoElement) -> Div {
    div()
        .h(px(30.0))
        .px_3()
        .flex()
        .items_center()
        .rounded_full()
        .text_size(px(12.0))
        .text_color(rgb(TEXT_SOFT))
        .hover(|button| button.bg(tone(SURFACE_HOVER)))
        .child(label)
}

pub(crate) fn compact_plus_button() -> Div {
    compact_button(glyph(Glyph::Plus, 14.0, TEXT_SOFT))
        .size(px(28.0))
        .px_0()
        .justify_center()
}

pub(crate) fn compact_header_plus_button() -> Div {
    compact_plus_button().mr(px(-7.0))
}

pub(crate) fn compact_panel() -> Div {
    div()
        .w_full()
        .rounded(px(PANEL_RADIUS))
        .border_1()
        .border_color(tone(LINE))
        .bg(tone(SURFACE))
        .overflow_hidden()
}

pub(crate) fn compact_panel_header(title: impl IntoElement, action: Option<AnyElement>) -> Div {
    div()
        .min_h(px(COMPACT_PANEL_HEADER_HEIGHT))
        .px_4()
        .py(px(10.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(tone(LINE))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT))
                .child(title),
        )
        .when_some(action, |header, action| header.child(action))
}

pub(crate) const SOUND_VOLUME_STEPS: [(&str, f32); 5] = [
    ("Off", 0.0),
    ("25%", 0.25),
    ("50%", 0.5),
    ("75%", 0.75),
    ("100%", 1.0),
];

pub(crate) fn canvas_button() -> Div {
    div()
        .flex()
        .items_center()
        .rounded(px(8.0))
        .border_1()
        .border_color(tone(LINE))
        .bg(tone(CANVAS))
        .text_size(px(11.0))
        .text_color(rgb(TEXT_SOFT))
        .hover(|button| button.bg(tone(SURFACE_HOVER)).text_color(rgb(TEXT)))
}

pub(crate) fn disclosure_button(label: impl IntoElement) -> Div {
    canvas_button()
        .w(px(220.0))
        .h(px(CONTROL_HEIGHT))
        .px_3()
        .flex_none()
        .gap_2()
        .child(
            div()
                .min_w(px(0.0))
                .flex_1()
                .overflow_x_hidden()
                .truncate()
                .child(label),
        )
        .child(
            div()
                .flex_none()
                .child(glyph(Glyph::ChevronDown, 13.0, MUTED)),
        )
}

pub(crate) fn settings_row(
    title: &'static str,
    description: impl IntoElement,
    control: impl IntoElement,
) -> Div {
    div()
        .w_full()
        .min_h(px(58.0))
        .px(px(14.0))
        .py(px(12.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .border_b_1()
        .border_color(tone(LINE))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(settings_copy(title, description)),
        )
        .child(control)
}

pub(crate) fn settings_panel() -> Div {
    compact_panel().relative()
}

pub(crate) fn segmented_control() -> Div {
    div()
        .h(px(CONTROL_HEIGHT))
        .p(px(2.0))
        .flex_none()
        .flex()
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(rgb(0x2e2e34))
        .bg(rgb(0x18181b))
}

pub(crate) fn segmented_item(selected: bool) -> Div {
    div()
        .h(px(28.0))
        .px_3()
        .flex()
        .items_center()
        .rounded_full()
        .text_size(px(11.5))
        .font_weight(if selected {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(if selected { rgb(TEXT) } else { rgb(MUTED) })
        .when(selected, |item| item.bg(tone(SURFACE_SELECTED)))
        .when(!selected, |item| {
            item.hover(|item| {
                item.bg(tone(SEGMENTED_ITEM_HOVER))
                    .text_color(rgb(TEXT_SOFT))
            })
        })
}

/// A [`segmented_control`] whose selection indicator slides between items.
/// `position` is a fractional item index and `widths` lists every item's
/// width in order; append the items with [`sliding_segmented_item`].
pub(crate) fn sliding_segmented_control(position: f32, widths: &[f32]) -> Div {
    let (left, width) = segmented_geometry(position, widths);
    segmented_control().relative().child(
        div()
            .absolute()
            .left(px(left))
            .top(px(2.0))
            .w(px(width))
            .h(px(28.0))
            .rounded_full()
            .border_1()
            .border_color(rgb(0x4a4a52))
            .bg(rgb(0x3a3a41))
            .shadow(vec![gpui::BoxShadow {
                color: gpui::hsla(0.0, 0.0, 0.0, 0.25),
                offset: gpui::point(px(0.0), px(1.0)),
                blur_radius: px(4.0),
                spread_radius: px(0.0),
            }]),
    )
}

/// A fixed-width, centered item that stays transparent so the sliding
/// indicator beneath it shows through.
pub(crate) fn sliding_segmented_item(width: f32, selected: bool) -> Div {
    segmented_item(selected)
        .w(px(width))
        .px(px(0.0))
        .justify_center()
        .bg(rgba(0x00000000))
}

fn segmented_geometry(position: f32, widths: &[f32]) -> (f32, f32) {
    let last = widths.len().saturating_sub(1);
    let position = position.clamp(0.0, last as f32);
    let lower = (position.floor() as usize).min(last);
    let upper = (lower + 1).min(last);
    let progress = position - lower as f32;
    let left = |index: usize| 2.0 + widths[..index].iter().sum::<f32>();
    (
        left(lower) + (left(upper) - left(lower)) * progress,
        widths[lower] + (widths[upper] - widths[lower]) * progress,
    )
}

pub(crate) fn mix_color(from: Rgba, to: Rgba, position: f32) -> Rgba {
    let position = position.clamp(0.0, 1.0);
    Rgba {
        r: from.r + (to.r - from.r) * position,
        g: from.g + (to.g - from.g) * position,
        b: from.b + (to.b - from.b) * position,
        a: from.a + (to.a - from.a) * position,
    }
}

pub(crate) fn empty_message(message: &'static str) -> AnyElement {
    div()
        .p_6()
        .text_size(px(12.0))
        .text_color(rgb(FAINT))
        .child(message)
        .into_any_element()
}

pub(crate) fn error_message(message: &'static str, error: String) -> AnyElement {
    div()
        .p_6()
        .flex()
        .flex_col()
        .gap_2()
        .text_size(px(12.0))
        .text_color(rgb(NEGATIVE))
        .child(message)
        .child(
            div()
                .text_size(px(11.0))
                .line_height(px(17.0))
                .text_color(rgb(MUTED))
                .child(error),
        )
        .into_any_element()
}

/// Line icons for menus, buttons and chips, from the same Lucide set as the sidebar's (ISC
/// licence).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Glyph {
    Apps,
    Back,
    Bolt,
    Book,
    Bug,
    Calendar,
    Check,
    ChevronDown,
    ChevronRight,
    Clock,
    Close,
    Copy,
    Cursor,
    Download,
    Folder,
    Gear,
    Gift,
    Globe,
    History,
    Keyboard,
    Layers,
    Mic,
    More,
    Notes,
    Pencil,
    People,
    Plus,
    Power,
    Redo,
    Replace,
    Reset,
    Search,
    Send,
    Shield,
    Sliders,
    Sparkles,
    Speed,
    Star,
    Stop,
    Text,
    Trash,
    Undo,
    Wand,
}

impl Glyph {
    fn paths(self) -> &'static str {
        match self {
            Self::Apps => {
                r#"<rect width="7" height="7" x="3" y="3" rx="1.5"/><rect width="7" height="7" x="14" y="3" rx="1.5"/><rect width="7" height="7" x="14" y="14" rx="1.5"/><rect width="7" height="7" x="3" y="14" rx="1.5"/>"#
            }
            Self::Back => r#"<path d="m15 18-6-6 6-6"/>"#,
            Self::ChevronRight => r#"<path d="m9 18 6-6-6-6"/>"#,
            Self::Bolt => {
                r#"<path d="M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.92 6.02A1 1 0 0 0 13 10h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.92-6.02A1 1 0 0 0 11 14z"/>"#
            }
            Self::Book => NavigationIcon::Dictionary.line_icon(),
            Self::Bug => {
                r#"<path d="m8 2 1.88 1.88"/><path d="M14.12 3.88 16 2"/><path d="M9 7.13v-1a3.003 3.003 0 1 1 6 0v1"/><path d="M12 20c-3.3 0-6-2.7-6-6v-3a4 4 0 0 1 4-4h4a4 4 0 0 1 4 4v3c0 3.3-2.7 6-6 6"/><path d="M12 20v-9"/><path d="M6.53 9C4.6 8.8 3 7.1 3 5"/><path d="M6 13H2"/><path d="M3 21c0-2.1 1.7-3.9 3.8-4"/><path d="M20.97 5c0 2.1-1.6 3.8-3.5 4"/><path d="M22 13h-4"/><path d="M17.2 17c2.1.1 3.8 1.9 3.8 4"/>"#
            }
            Self::Calendar => {
                r#"<path d="M8 2v4"/><path d="M16 2v4"/><rect width="18" height="18" x="3" y="4" rx="2"/><path d="M3 10h18"/>"#
            }
            Self::Check => r#"<path d="M20 6 9 17l-5-5"/>"#,
            Self::ChevronDown => r#"<path d="m6 9 6 6 6-6"/>"#,
            Self::Clock => r#"<circle cx="12" cy="12" r="10"/><path d="M12 6v6l4 2"/>"#,
            Self::Close => r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#,
            Self::Copy => {
                r#"<rect width="14" height="14" x="8" y="8" rx="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>"#
            }
            Self::Cursor => {
                r#"<path d="M4.037 4.688a.495.495 0 0 1 .651-.651l16 6.5a.5.5 0 0 1-.063.947l-6.124 1.58a2 2 0 0 0-1.438 1.435l-1.579 6.126a.5.5 0 0 1-.947.063z"/>"#
            }
            Self::Download => {
                r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="m7 10 5 5 5-5"/><path d="M12 15V3"/>"#
            }
            Self::Folder => {
                r#"<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/>"#
            }
            Self::Gear => NavigationIcon::Preferences.line_icon(),
            Self::Gift => {
                r#"<rect x="3" y="8" width="18" height="4" rx="1"/><path d="M12 8v13"/><path d="M19 12v7a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2v-7"/><path d="M7.5 8a2.5 2.5 0 0 1 0-5A4.8 8 0 0 1 12 8a4.8 8 0 0 1 4.5-5 2.5 2.5 0 0 1 0 5"/>"#
            }
            Self::Globe => {
                r#"<circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20"/><path d="M2 12h20"/>"#
            }
            Self::History => NavigationIcon::History.line_icon(),
            Self::Keyboard => NavigationIcon::Typing.line_icon(),
            Self::Layers => NavigationIcon::Modes.line_icon(),
            Self::Mic => NavigationIcon::Settings.line_icon(),
            Self::More => {
                r#"<circle cx="5" cy="12" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/>"#
            }
            Self::Notes => NavigationIcon::Meetings.line_icon(),
            Self::Pencil => {
                r#"<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/><path d="m15 5 4 4"/>"#
            }
            Self::People => {
                r#"<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/>"#
            }
            Self::Plus => r#"<path d="M5 12h14"/><path d="M12 5v14"/>"#,
            Self::Power => r#"<path d="M12 2v10"/><path d="M18.4 6.6a9 9 0 1 1-12.77.04"/>"#,
            Self::Redo => {
                r#"<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/>"#
            }
            Self::Replace => {
                r#"<path d="m16 3 4 4-4 4"/><path d="M20 7H4"/><path d="m8 21-4-4 4-4"/><path d="M4 17h16"/>"#
            }
            Self::Reset => {
                r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/>"#
            }
            Self::Search => r#"<circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/>"#,
            Self::Send => r#"<path d="m5 12 7-7 7 7"/><path d="M12 19V5"/>"#,
            Self::Shield => {
                r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/>"#
            }
            Self::Sliders => NavigationIcon::General.line_icon(),
            Self::Sparkles => NavigationIcon::Transforms.line_icon(),
            Self::Speed => r#"<path d="m12 14 4-4"/><path d="M3.34 19a10 10 0 1 1 17.32 0"/>"#,
            Self::Star => {
                r#"<path d="M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.123 2.123 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.123 2.123 0 0 0-.611 1.878l.882 5.14a.53.53 0 0 1-.771.56l-4.618-2.428a2.122 2.122 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.139a2.122 2.122 0 0 0-.611-1.879L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.122 2.122 0 0 0 1.597-1.16z"/>"#
            }
            Self::Stop => r#"<rect width="14" height="14" x="5" y="5" rx="2"/>"#,
            Self::Text => r#"<path d="M15 18H3"/><path d="M17 6H3"/><path d="M21 12H3"/>"#,
            Self::Trash => {
                r#"<path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/><path d="M10 11v6"/><path d="M14 11v6"/>"#
            }
            Self::Undo => r#"<path d="M9 14 4 9l5-5"/><path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11"/>"#,
            Self::Wand => {
                r#"<path d="m21.64 3.64-1.28-1.28a1.21 1.21 0 0 0-1.72 0L2.36 18.64a1.21 1.21 0 0 0 0 1.72l1.28 1.28a1.2 1.2 0 0 0 1.72 0L21.64 5.36a1.2 1.2 0 0 0 0-1.72"/><path d="m14 7 3 3"/><path d="M5 6v4"/><path d="M19 14v4"/><path d="M10 2v2"/><path d="M7 8H3"/><path d="M21 16h-4"/><path d="M11 3H9"/>"#
            }
        }
    }
}

/// Accent tints for page badges. Each badge pairs a white glyph with a dark
/// tinted square so colour reads as identity, not decoration.
// One step off ACCENT, so badges stay blue whatever the Mac's accent colour is.
pub(crate) const TINT_BLUE: u32 = 0x0a84fe;
pub(crate) const TINT_PURPLE: u32 = 0xbf5af2;
pub(crate) const TINT_GREEN: u32 = 0x30d158;
pub(crate) const TINT_ORANGE: u32 = 0xff9f0a;
pub(crate) const TINT_PINK: u32 = 0xff375f;
pub(crate) const TINT_TEAL: u32 = 0x40c8e0;
pub(crate) const TINT_INDIGO: u32 = 0x5e5ce6;
pub(crate) const TINT_GRAY: u32 = 0x8e8e93;

/// `tint` laid over the card surface at `amount`, as an opaque colour.
pub(crate) fn tinted(tint: u32, amount: f32) -> Rgba {
    mix_color(tone(SURFACE), rgb(tint), amount)
}

/// A crisp line glyph drawn in `color` (0xRRGGBB).
pub(crate) fn glyph(glyph: Glyph, size: f32, color: u32) -> AnyElement {
    line_icon(glyph.paths(), size, color)
}

/// A plain line glyph in the muted colour, sized from the old badge size. The tint is kept
/// in the signature for callers but no longer colours anything: the look is one-colour.
pub(crate) fn glyph_badge(icon: Glyph, size: f32, _tint: u32) -> AnyElement {
    let icon_size = (size * 0.5).clamp(14.0, 20.0);
    div()
        .size(px(icon_size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(glyph(icon, icon_size, MUTED))
        .into_any_element()
}

/// A small read-only capsule for metadata (app names, durations, aliases).
pub(crate) fn chip(label: impl IntoElement) -> Div {
    chip_frame().px(px(10.0)).child(label)
}

/// A metadata capsule led by an icon.
pub(crate) fn icon_chip(icon: impl IntoElement, label: impl IntoElement) -> Div {
    chip_frame()
        .pl(px(7.0))
        .pr(px(10.0))
        .child(icon)
        .child(label)
}

fn chip_frame() -> Div {
    div()
        .h(px(24.0))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .rounded(px(6.0))
        .bg(rgb(0x2b2b30))
        .text_size(px(11.0))
        .text_color(rgb(TEXT_SOFT))
}

/// A header action with a leading icon, styled like [`header_button`].
pub(crate) fn glyph_button(icon: Glyph, label: impl IntoElement) -> Div {
    header_button(icon_label(icon, TEXT, label))
}

/// A button's label with its icon in front. `color` is the icon's, the same as the text's.
pub(crate) fn icon_label(icon: Glyph, color: u32, label: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(glyph(icon, 14.0, color))
        .child(label)
}

/// One action in a popup menu: an icon and its name, red when it deletes something.
pub(crate) fn menu_item(icon: Glyph, label: impl IntoElement, danger: bool) -> Div {
    div()
        .w_full()
        .h(px(30.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(9.0))
        .rounded(px(6.0))
        .text_size(px(12.5))
        .text_color(rgb(if danger { NEGATIVE } else { TEXT }))
        .hover(|item| item.bg(tone(SURFACE_SELECTED)))
        .child(glyph(icon, 15.0, if danger { NEGATIVE } else { MUTED }))
        .child(label)
}

/// A pane header. The one-line explanation is no longer shown: pages carry only their
/// title.
pub(crate) fn pane_header_with_subtitle(
    title: &'static str,
    _subtitle: &'static str,
    action: Option<AnyElement>,
) -> AnyElement {
    pane_header_with_action(title, action)
}

/// A panel title: tinted badge, title and one line of explanation.
pub(crate) fn panel_title(
    icon: Glyph,
    tint: u32,
    title: &'static str,
    subtitle: &'static str,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(glyph_badge(icon, 28.0, tint))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(1.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(rgb(MUTED))
                        .child(subtitle),
                ),
        )
        .into_any_element()
}

/// A section heading inside list+detail panes: title case with an optional
/// count.
pub(crate) fn group_heading(label: impl Into<String>, count: Option<usize>) -> Div {
    div()
        .px_2()
        .pt_3()
        .pb_1()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(FAINT))
                .child(label.into().to_uppercase()),
        )
        .when_some(count, |heading, count| {
            heading.child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(FAINT))
                    .child(count.to_string()),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::{
        ACCENT, ACCENT_SOFT, TINT_BLUE, accent_variant_for, segmented_geometry, split_sided_keycap,
        svg_color,
    };

    #[test]
    fn icon_colors_swap_red_and_blue() {
        assert_eq!(svg_color(0xff6961), 0x6169ff);
        assert_eq!(svg_color(0x98989d), 0x9d9898);
        assert_eq!(svg_color(svg_color(ACCENT)), ACCENT);
    }

    #[test]
    fn accents_follow_the_macs_accent_colour() {
        let pink = 0xff2d92;
        assert_eq!(accent_variant_for(ACCENT, pink, false), Some(pink));
        assert_eq!(accent_variant_for(ACCENT, pink, true), Some(pink));
        // Softer accent text is lighter on dark and darker on light, but still pink.
        let soft_dark = accent_variant_for(ACCENT_SOFT, pink, false).unwrap();
        let soft_light = accent_variant_for(ACCENT_SOFT, pink, true).unwrap();
        assert!(soft_dark & 0xff > pink & 0xff);
        assert!(soft_light >> 16 < pink >> 16);
        // Page badges keep their own colour, and other colours are left alone.
        assert_eq!(accent_variant_for(TINT_BLUE, pink, false), None);
        assert_eq!(accent_variant_for(0x242427, pink, false), None);
    }

    #[test]
    fn side_badges_only_apply_to_sided_modifiers() {
        assert_eq!(split_sided_keycap("L⌥"), (Some("L"), "⌥".into()));
        assert_eq!(split_sided_keycap("R⌘"), (Some("R"), "⌘".into()));
        assert_eq!(split_sided_keycap("Return"), (None, "Return".into()));
    }

    #[test]
    fn segmented_indicator_interpolates_between_uneven_items() {
        let widths = [50.0, 90.0, 80.0];
        assert_eq!(segmented_geometry(0.0, &widths), (2.0, 50.0));
        assert_eq!(segmented_geometry(1.0, &widths), (52.0, 90.0));
        assert_eq!(segmented_geometry(2.0, &widths), (142.0, 80.0));
        assert_eq!(segmented_geometry(0.5, &widths), (27.0, 70.0));
        assert_eq!(segmented_geometry(-1.0, &widths), (2.0, 50.0));
        assert_eq!(segmented_geometry(5.0, &widths), (142.0, 80.0));
        assert_eq!(segmented_geometry(2.5, &[34.0; 5]), (87.0, 34.0));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod layout_tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext, Window, size};

    struct SettingsRow;

    impl Render for SettingsRow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w_full().child(
                settings_row(
                    "Microphone mode",
                    "Default: keeps the microphone open for the fastest start. A short pre-roll helps catch the beginning of speech. Audio is not saved by default.",
                    div()
                        .debug_selector(|| "settings-control".into())
                        .w(px(220.0))
                        .h(px(CONTROL_HEIGHT))
                        .flex_none(),
                )
                .debug_selector(|| "settings-row".into()),
            )
        }
    }

    #[gpui::test]
    fn settings_row_wraps_copy_without_displacing_fixed_control(cx: &mut TestAppContext) {
        // Real GPUI/Taffy layout with deterministic test-platform text metrics.
        let (_, cx) = cx.add_window_view(|_, _| SettingsRow);
        let mut heights = Vec::new();
        for width in [940.0, 756.0, 576.0] {
            cx.simulate_resize(size(px(width), px(400.0)));
            cx.run_until_parked();
            let row = cx.debug_bounds("settings-row").unwrap();
            let copy = cx.debug_bounds("settings-copy").unwrap();
            let control = cx.debug_bounds("settings-control").unwrap();
            assert_eq!(row.size.width, px(width));
            assert_eq!(control.size.width, px(220.0));
            assert_eq!(control.size.height, px(CONTROL_HEIGHT));
            assert!(
                control.right() <= row.right(),
                "{width}: {control:?} outside {row:?}"
            );
            assert!(copy.left() >= row.left());
            assert!(
                copy.right() + px(16.0) <= control.left(),
                "{width}: gap between {copy:?} and {control:?} is below 16px"
            );
            assert!(copy.top() >= row.top() && copy.bottom() <= row.bottom());
            heights.push((row.size.height, copy.size.height));
        }
        assert!(
            heights[2].0 > heights[0].0,
            "narrow row must grow: {heights:?}"
        );
        assert!(
            heights[2].1 > heights[0].1,
            "narrow copy must wrap: {heights:?}"
        );
    }
}
