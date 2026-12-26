use std::ffi::{c_char, c_void};
use std::ptr;

use color_eyre::eyre::{Result, eyre};

type CfTypeRef = *const c_void;
type CfStringRef = *const c_void;
type AxUiElementRef = *const c_void;

const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
/// `kAXValueTypeCFRange`.
const AX_VALUE_CF_RANGE: u32 = 4;
/// `kAXValueTypeCGRect`.
const AX_VALUE_CG_RECT: u32 = 3;

/// A `CGRect`: screen points with the origin at the top left of the main display.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CfRange {
    location: isize,
    length: isize,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> AxUiElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AxUiElementRef,
        attribute: CfStringRef,
        value: *mut CfTypeRef,
    ) -> i32;
    fn AXUIElementSetMessagingTimeout(element: AxUiElementRef, timeout_in_seconds: f32) -> i32;
    fn AXUIElementCreateSystemWide() -> AxUiElementRef;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: AxUiElementRef,
        parameterized_attribute: CfStringRef,
        parameter: CfTypeRef,
        result: *mut CfTypeRef,
    ) -> i32;
    fn AXValueCreate(value_type: u32, value: *const c_void) -> CfTypeRef;
    fn AXValueGetValue(value: CfTypeRef, value_type: u32, value: *mut c_void) -> bool;
    fn AXUIElementGetPid(element: AxUiElementRef, pid: *mut i32) -> i32;
    fn AXUIElementSetAttributeValue(
        element: AxUiElementRef,
        attribute: CfStringRef,
        value: CfTypeRef,
    ) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorGetTypeID() -> usize;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFGetTypeID(value: CfTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringGetLength(value: CfStringRef) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetCString(
        value: CfStringRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        string: *const c_char,
        encoding: u32,
    ) -> CfStringRef;
    fn CFRelease(value: CfTypeRef);
    fn CFRetain(value: CfTypeRef) -> CfTypeRef;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(array: CfTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CfTypeRef, index: isize) -> CfTypeRef;
    fn CFHash(value: CfTypeRef) -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFDictionaryGetValue(dictionary: CfTypeRef, key: CfTypeRef) -> CfTypeRef;
    fn CFAttributedStringGetTypeID() -> usize;
    fn CFAttributedStringGetLength(string: CfTypeRef) -> isize;
    fn CFAttributedStringGetAttribute(
        string: CfTypeRef,
        location: isize,
        name: CfStringRef,
        effective_range: *mut CfRange,
    ) -> CfTypeRef;
    fn CFNumberGetValue(number: CfTypeRef, number_type: isize, value: *mut c_void) -> bool;
    static kCFBooleanTrue: CfTypeRef;
}

/// `kCFNumberSInt64Type`.
const CF_NUMBER_SINT64: isize = 4;
/// `kCFNumberDoubleType`.
const CF_NUMBER_DOUBLE: isize = 13;

/// A key shortcut shown in an app's menus.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuShortcut {
    /// Where it is, for example "Edit › Paste and Match Style".
    pub path: String,
    /// The character the menu shows, when it has one.
    pub character: Option<String>,
    /// The key code, when the menu gives one.
    pub key_code: Option<u16>,
    /// `kAXMenuItemModifier…` bits: 1 Shift, 2 Option, 4 Control, 8 no Command.
    pub modifiers: u8,
}

/// Every key shortcut in an app's menu bar, the Apple menu left out. Read only; nothing
/// is changed. Gives up after `budget` so a busy app can't hold Hello up.
pub fn menu_shortcuts(pid: i32, budget: std::time::Duration) -> Vec<MenuShortcut> {
    let started = std::time::Instant::now();
    let Ok(application) = bounded_element(
        unsafe { AXUIElementCreateApplication(pid) },
        "could not inspect the application",
        "could not bound communication with the application",
    ) else {
        return Vec::new();
    };
    let Ok(menu_bar) = copy_attribute(&application, c"AXMenuBar", "no menu bar") else {
        return Vec::new();
    };
    let mut shortcuts = Vec::new();
    for top in children(&menu_bar).into_iter().skip(1) {
        let title = optional_string(&top, c"AXTitle").unwrap_or_default();
        for menu in children(&top) {
            collect_menu_shortcuts(&menu, &title, 0, started, budget, &mut shortcuts);
        }
        if started.elapsed() > budget {
            break;
        }
    }
    shortcuts
}

fn collect_menu_shortcuts(
    menu: &CfObject,
    path: &str,
    depth: usize,
    started: std::time::Instant,
    budget: std::time::Duration,
    shortcuts: &mut Vec<MenuShortcut>,
) {
    const MAX_DEPTH: usize = 3;
    const MAX_ITEMS: usize = 4_000;
    for item in children(menu) {
        if started.elapsed() > budget || shortcuts.len() >= MAX_ITEMS {
            return;
        }
        let title = optional_string(&item, c"AXTitle").unwrap_or_default();
        let item_path = if title.is_empty() {
            path.to_string()
        } else {
            format!("{path} \u{203a} {title}")
        };
        let character = optional_string(&item, c"AXMenuItemCmdChar").filter(|c| !c.is_empty());
        let key_code = optional_number(&item, c"AXMenuItemCmdVirtualKey")
            .and_then(|code| u16::try_from(code).ok());
        if character.is_some() || key_code.is_some() {
            let modifiers = optional_number(&item, c"AXMenuItemCmdModifiers").unwrap_or(0);
            shortcuts.push(MenuShortcut {
                path: item_path.clone(),
                character,
                key_code,
                modifiers: (modifiers & 0x0f) as u8,
            });
        }
        if depth < MAX_DEPTH {
            for submenu in children(&item) {
                collect_menu_shortcuts(&submenu, &item_path, depth + 1, started, budget, shortcuts);
            }
        }
    }
}

fn optional_number(element: &CfObject, attribute: &std::ffi::CStr) -> Option<i64> {
    let value = copy_attribute(element, attribute, "missing").ok()?;
    if unsafe { CFGetTypeID(value.0) } != unsafe { CFNumberGetTypeID() } {
        return None;
    }
    let mut number = 0_i64;
    unsafe { CFNumberGetValue(value.0, CF_NUMBER_SINT64, (&raw mut number).cast()) }
        .then_some(number)
}

/// The focused text field as Hello Type sees it: who owns it, the text before the caret,
/// and where the caret is on screen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FocusedText {
    pub pid: i32,
    /// Identifies the field, so a change of focus is noticed.
    pub element: usize,
    pub text_before_caret: String,
    /// A password field: never read for learning, never suggested into.
    pub secure: bool,
    /// Where the caret is, when the app says.
    pub caret: Option<ScreenRect>,
    /// What is needed to draw text at the caret as if the field had typed it.
    pub look: FieldLook,
}

/// How the text around the caret looks, as far as the app says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldLook {
    /// A field for longer text (a message, a document), not a search or address field.
    pub multiline: bool,
    /// The field on screen.
    pub frame: Option<ScreenRect>,
    /// Where its lines of text start.
    pub text_left: Option<f64>,
    /// The text after the caret on the same line. macOS's own word prediction shows up here
    /// too.
    pub follows: String,
    /// PostScript name and size.
    pub font: Option<(String, f64)>,
    /// sRGB red, green and blue.
    pub color: Option<(f64, f64, f64)>,
}

/// The focused text field, with up to `limit` characters before the caret. `None` when no
/// text field has focus or the app does not expose its text.
pub fn focused_text(limit: usize) -> Option<FocusedText> {
    capture_focused_text(limit).ok()
}

/// Up to `limit` characters (UTF-16 units) right before the caret in the focused text
/// field, read locally and never stored. An empty string means the caret is at the
/// start. `None` when the app doesn't expose its text (secure fields, some web views).
pub fn text_before_caret(limit: usize) -> Option<String> {
    capture_text_before_caret(limit).ok()
}

/// The whole text of the focused field and which field it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldText {
    pub pid: i32,
    pub element: usize,
    pub text: String,
}

/// All the text in the focused field, when it holds at most `limit` characters (UTF-16
/// units). `None` for password fields, fields that hide their text and long documents.
pub fn focused_value(limit: usize) -> Option<FieldText> {
    capture_focused_value(limit).ok()
}

/// The text selected in the focused field, when the app shares it. Never read from a
/// password field.
pub fn selected_text() -> Option<String> {
    capture_selected_text().ok()
}

pub fn focused_window_title(pid: i32) -> Option<String> {
    capture_focused_window_title(pid)
        .ok()
        .filter(|title| !title.is_empty())
}

/// One top-level window of an application, with the labels of its toolbar
/// controls (where browsers show the signed-in profile).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowLabels {
    pub title: String,
    pub controls: Vec<String>,
}

/// Titles of every window the application exposes, front-most first.
pub fn window_titles(pid: i32) -> Vec<String> {
    application_windows(pid)
        .unwrap_or_default()
        .iter()
        .filter_map(|window| optional_string(window, c"AXTitle"))
        .filter(|title| !title.is_empty())
        .collect()
}

/// Window titles plus the button labels inside each window, read to a bounded
/// depth so a large web page cannot stall the caller.
pub fn window_labels(pid: i32) -> Vec<WindowLabels> {
    const MAX_NODES: usize = 600;
    const MAX_DEPTH: usize = 9;
    let Ok(windows) = application_windows(pid) else {
        return Vec::new();
    };
    windows
        .iter()
        .map(|window| {
            let title = optional_string(window, c"AXTitle").unwrap_or_default();
            let mut controls = Vec::new();
            let mut queue: std::collections::VecDeque<(CfObject, usize)> = children(window)
                .into_iter()
                .map(|child| (child, 1))
                .collect();
            let mut visited = 0;
            while let Some((element, depth)) = queue.pop_front() {
                visited += 1;
                if visited > MAX_NODES {
                    break;
                }
                let role = optional_string(&element, c"AXRole").unwrap_or_default();
                // Web content is skipped: profile and account controls live in
                // the browser's own toolbar.
                if role == "AXWebArea" {
                    continue;
                }
                if matches!(role.as_str(), "AXButton" | "AXMenuButton" | "AXPopUpButton") {
                    for attribute in [c"AXTitle", c"AXDescription", c"AXHelp"] {
                        if let Some(label) = optional_string(&element, attribute)
                            && !label.is_empty()
                            && label.len() <= 160
                        {
                            controls.push(label);
                        }
                    }
                }
                if depth < MAX_DEPTH {
                    queue.extend(
                        children(&element)
                            .into_iter()
                            .map(|child| (child, depth + 1)),
                    );
                }
            }
            WindowLabels { title, controls }
        })
        .collect()
}

/// The text shown in the application's front window (titles, labels, static text and
/// web text), read to a bounded depth and size so a large page cannot stall the caller.
pub fn visible_text(pid: i32) -> Vec<String> {
    const MAX_NODES: usize = 1_500;
    const MAX_DEPTH: usize = 24;
    const MAX_CHARS: usize = 30_000;
    let Ok(windows) = application_windows(pid) else {
        return Vec::new();
    };
    let Some(window) = windows.into_iter().next() else {
        return Vec::new();
    };
    let mut texts = Vec::new();
    let mut total = 0;
    if let Some(title) = optional_string(&window, c"AXTitle").filter(|title| !title.is_empty()) {
        total += title.len();
        texts.push(title);
    }
    let mut queue: std::collections::VecDeque<(CfObject, usize)> = children(&window)
        .into_iter()
        .map(|child| (child, 1))
        .collect();
    let mut visited = 0;
    while let Some((element, depth)) = queue.pop_front() {
        visited += 1;
        if visited > MAX_NODES || total > MAX_CHARS {
            break;
        }
        let role = optional_string(&element, c"AXRole").unwrap_or_default();
        if matches!(
            role.as_str(),
            "AXSecureTextField" | "AXTextField" | "AXTextArea"
        ) {
            continue;
        }
        let attributes: &[&std::ffi::CStr] = match role.as_str() {
            "AXStaticText" => &[c"AXValue"],
            "AXHeading" | "AXLink" | "AXButton" | "AXCell" | "AXRow" => {
                &[c"AXTitle", c"AXDescription"]
            }
            _ => &[],
        };
        for attribute in attributes {
            if let Some(text) = optional_string(&element, attribute)
                && !text.is_empty()
                && text.len() <= 400
            {
                total += text.len();
                texts.push(text);
            }
        }
        if depth < MAX_DEPTH {
            queue.extend(
                children(&element)
                    .into_iter()
                    .map(|child| (child, depth + 1)),
            );
        }
    }
    texts
}

/// The text of a call's web page as (role, text): static text, and button and heading
/// labels, from the app's window whose title starts with `title_prefix` (case ignored).
/// Chromium browsers build their page tree for Accessibility only when asked, so
/// this asks first (`AXManualAccessibility`, which changes nothing on screen).
pub fn call_page_text(pid: i32, title_prefix: &str) -> Vec<(String, String)> {
    const MAX_NODES: usize = 4_000;
    const MAX_DEPTH: usize = 40;
    enable_page_accessibility(pid);
    let Ok(windows) = application_windows(pid) else {
        return Vec::new();
    };
    call_page_text_in(windows, title_prefix, MAX_NODES, MAX_DEPTH)
}

/// Asks a Chromium browser to build its page tree for Accessibility
/// (`AXManualAccessibility`); it changes nothing on screen.
pub fn enable_page_accessibility(pid: i32) {
    if let Ok(application) = bounded_element(
        // SAFETY: The create API returns a retained Core Foundation object.
        unsafe { AXUIElementCreateApplication(pid) },
        "could not inspect the application",
        "could not bound communication with the application",
    ) && let Ok(attribute) = cf_string_literal(c"AXManualAccessibility")
    {
        let attribute = CfObject(attribute);
        // SAFETY: Both values are live Core Foundation objects; failure is harmless.
        unsafe { AXUIElementSetAttributeValue(application.0, attribute.0, kCFBooleanTrue) };
    }
}

fn call_page_text_in(
    windows: Vec<CfObject>,
    title_prefix: &str,
    max_nodes: usize,
    max_depth: usize,
) -> Vec<(String, String)> {
    let prefix = title_prefix.to_lowercase();
    let Some(window) = windows.into_iter().find(|window| {
        optional_string(window, c"AXTitle")
            .is_some_and(|title| title.to_lowercase().starts_with(&prefix))
    }) else {
        return Vec::new();
    };
    let mut texts = Vec::new();
    let mut queue: std::collections::VecDeque<(CfObject, usize, bool)> = children(&window)
        .into_iter()
        .map(|child| (child, 1, false))
        .collect();
    let mut visited = 0;
    while let Some((element, depth, in_page)) = queue.pop_front() {
        visited += 1;
        if visited > max_nodes {
            break;
        }
        let role = optional_string(&element, c"AXRole").unwrap_or_default();
        let in_page = in_page || role == "AXWebArea";
        if in_page {
            let attributes: &[&std::ffi::CStr] = match role.as_str() {
                "AXStaticText" => &[c"AXValue"],
                "AXButton" | "AXHeading" => &[c"AXTitle", c"AXDescription"],
                _ => &[],
            };
            for attribute in attributes {
                if let Some(text) = optional_string(&element, attribute)
                    && !text.is_empty()
                    && text.len() <= 200
                {
                    texts.push((role.clone(), text));
                }
            }
        }
        if depth < max_depth && !matches!(role.as_str(), "AXTextField" | "AXTextArea") {
            queue.extend(
                children(&element)
                    .into_iter()
                    .map(|child| (child, depth + 1, in_page)),
            );
        }
    }
    texts
}

fn application_windows(pid: i32) -> Result<Vec<CfObject>> {
    // SAFETY: The create/copy APIs return retained Core Foundation objects.
    let application = bounded_element(
        unsafe { AXUIElementCreateApplication(pid) },
        "could not inspect the application",
        "could not bound communication with the application",
    )?;
    let windows = copy_attribute(&application, c"AXWindows", "the application has no windows")?;
    Ok(array_elements(&windows))
}

fn children(element: &CfObject) -> Vec<CfObject> {
    copy_attribute(element, c"AXChildren", "no children")
        .map(|children| array_elements(&children))
        .unwrap_or_default()
}

fn array_elements(array: &CfObject) -> Vec<CfObject> {
    if unsafe { CFGetTypeID(array.0) } != unsafe { CFArrayGetTypeID() } {
        return Vec::new();
    }
    let count = unsafe { CFArrayGetCount(array.0) }.max(0);
    (0..count)
        .filter_map(|index| {
            let value = unsafe { CFArrayGetValueAtIndex(array.0, index) };
            if value.is_null() {
                return None;
            }
            // SAFETY: Values borrowed from the array are retained before use.
            let element = CfObject(unsafe { CFRetain(value) });
            unsafe { AXUIElementSetMessagingTimeout(element.0, 0.25) };
            Some(element)
        })
        .collect()
}

fn optional_string(element: &CfObject, attribute: &std::ffi::CStr) -> Option<String> {
    copy_attribute(element, attribute, "missing")
        .ok()
        .and_then(|value| cf_string(value.0).ok())
}

struct CfObject(CfTypeRef);

impl Drop for CfObject {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

fn bounded_element(
    element: AxUiElementRef,
    null_error: &'static str,
    timeout_error: &'static str,
) -> Result<CfObject> {
    if element.is_null() {
        return Err(eyre!(null_error));
    }
    let element = CfObject(element);
    if unsafe { AXUIElementSetMessagingTimeout(element.0, 0.25) } != 0 {
        return Err(eyre!(timeout_error));
    }
    Ok(element)
}

fn copy_attribute(
    element: &CfObject,
    name: &std::ffi::CStr,
    missing_error: &'static str,
) -> Result<CfObject> {
    let attribute = CfObject(cf_string_literal(name)?);
    let mut value = ptr::null();
    let status = unsafe { AXUIElementCopyAttributeValue(element.0, attribute.0, &mut value) };
    if status != 0 || value.is_null() {
        return Err(eyre!(missing_error));
    }
    Ok(CfObject(value))
}

fn capture_focused_window_title(pid: i32) -> Result<String> {
    // SAFETY: The create/copy APIs return retained Core Foundation objects.
    let application = bounded_element(
        unsafe { AXUIElementCreateApplication(pid) },
        "could not inspect the foreground application",
        "could not bound communication with the foreground application",
    )?;
    let window = copy_attribute(
        &application,
        c"AXFocusedWindow",
        "the foreground application has no focused window",
    )?;
    if unsafe { AXUIElementSetMessagingTimeout(window.0, 0.25) } != 0 {
        return Err(eyre!(
            "could not bound communication with the foreground window"
        ));
    }
    let title = copy_attribute(
        &window,
        c"AXTitle",
        "the foreground window does not expose a title",
    )?;
    cf_string(title.0)
}

fn capture_text_before_caret(limit: usize) -> Result<String> {
    // SAFETY: The create/copy APIs return retained Core Foundation objects.
    let system = bounded_element(
        unsafe { AXUIElementCreateSystemWide() },
        "could not inspect the focused application",
        "could not bound communication with the focused application",
    )?;
    let focused = copy_attribute(
        &system,
        c"AXFocusedUIElement",
        "no element has keyboard focus",
    )?;
    if unsafe { AXUIElementSetMessagingTimeout(focused.0, 0.25) } != 0 {
        return Err(eyre!(
            "could not bound communication with the focused element"
        ));
    }
    let selection = copy_attribute(
        &focused,
        c"AXSelectedTextRange",
        "the focused element has no text selection",
    )?;
    let mut caret = CfRange::default();
    if !unsafe { AXValueGetValue(selection.0, AX_VALUE_CF_RANGE, (&raw mut caret).cast()) } {
        return Err(eyre!("the text selection has an unexpected type"));
    }
    if caret.location <= 0 {
        return Ok(String::new());
    }
    let start = caret.location.saturating_sub(limit as isize).max(0);
    let range = CfRange {
        location: start,
        length: caret.location - start,
    };
    let parameter = unsafe { AXValueCreate(AX_VALUE_CF_RANGE, (&raw const range).cast()) };
    if parameter.is_null() {
        return Err(eyre!("could not describe the text range"));
    }
    let parameter = CfObject(parameter);
    let attribute = CfObject(cf_string_literal(c"AXStringForRange")?);
    let mut value = ptr::null();
    let status = unsafe {
        AXUIElementCopyParameterizedAttributeValue(focused.0, attribute.0, parameter.0, &mut value)
    };
    if status != 0 || value.is_null() {
        return Err(eyre!("the focused element does not expose its text"));
    }
    let value = CfObject(value);
    cf_string(value.0)
}

fn capture_focused_text(limit: usize) -> Result<FocusedText> {
    // SAFETY: The create/copy APIs return retained Core Foundation objects.
    let system = bounded_element(
        unsafe { AXUIElementCreateSystemWide() },
        "could not inspect the focused application",
        "could not bound communication with the focused application",
    )?;
    let focused = copy_attribute(
        &system,
        c"AXFocusedUIElement",
        "no element has keyboard focus",
    )?;
    if unsafe { AXUIElementSetMessagingTimeout(focused.0, 0.25) } != 0 {
        return Err(eyre!(
            "could not bound communication with the focused element"
        ));
    }
    let mut pid = 0;
    unsafe { AXUIElementGetPid(focused.0, &mut pid) };
    let element = unsafe { CFHash(focused.0) };
    // Native password fields have the secure role; web pages put it in the subrole.
    let role = optional_string(&focused, c"AXRole").unwrap_or_default();
    let subrole = optional_string(&focused, c"AXSubrole").unwrap_or_default();
    let secure = role == "AXSecureTextField" || subrole == "AXSecureTextField";
    if secure {
        return Ok(FocusedText {
            pid,
            element,
            secure,
            ..Default::default()
        });
    }
    let selection = copy_attribute(
        &focused,
        c"AXSelectedTextRange",
        "the focused element has no text selection",
    )?;
    let mut caret_range = CfRange::default();
    if !unsafe {
        AXValueGetValue(
            selection.0,
            AX_VALUE_CF_RANGE,
            (&raw mut caret_range).cast(),
        )
    } {
        return Err(eyre!("the text selection has an unexpected type"));
    }
    let text_before_caret = if caret_range.location <= 0 {
        String::new()
    } else {
        let start = caret_range.location.saturating_sub(limit as isize).max(0);
        string_for_range(
            &focused,
            CfRange {
                location: start,
                length: caret_range.location - start,
            },
        )?
    };
    // The right edge of the character before the caret is the surest: for an empty range at
    // the end of the text, macOS's own text views answer one line too high. The empty range
    // is for the start of a line, and for apps that only answer for it.
    let after_character = (caret_range.location > 0 && !text_before_caret.ends_with(['\n', '\r']))
        .then(|| {
            bounds_for_range(
                &focused,
                CfRange {
                    location: caret_range.location - 1,
                    length: 1,
                },
            )
        })
        .flatten()
        .filter(|rect| rect.height > 0.0)
        .map(|rect| ScreenRect {
            x: rect.x + rect.width,
            width: 0.0,
            ..rect
        });
    let caret = after_character.or_else(|| {
        bounds_for_range(
            &focused,
            CfRange {
                location: caret_range.location,
                length: 0,
            },
        )
        .filter(|rect| rect.height > 0.0)
    });
    let look = field_look(&focused, caret_range, role == "AXTextArea");
    Ok(FocusedText {
        pid,
        element,
        // Web editors put a no-break space where a space was typed at the end of a line.
        text_before_caret: text_before_caret.replace('\u{a0}', " "),
        secure,
        caret,
        look,
    })
}

/// Characters after the caret looked at for text on the same line.
const LINE_AHEAD: isize = 60;

fn field_look(element: &CfObject, caret: CfRange, multiline: bool) -> FieldLook {
    let one_character = |location: isize| CfRange {
        location,
        length: 1,
    };
    let ahead = optional_number(element, c"AXNumberOfCharacters")
        .map_or(1, |count| count as isize - caret.location)
        .min(LINE_AHEAD);
    let follows = if caret.length > 0 {
        // Typing would replace a selection, so nothing is ever offered over one.
        '\u{fffc}'.to_string()
    } else if ahead > 0 {
        let range = CfRange {
            location: caret.location,
            length: ahead,
        };
        string_for_range(element, range)
            .ok()
            .and_then(|next| next.lines().next().map(|line| line.trim_end().to_string()))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let frame = copy_attribute(element, c"AXFrame", "the field has no frame")
        .ok()
        .and_then(|value| {
            let mut rect = ScreenRect::default();
            unsafe { AXValueGetValue(value.0, AX_VALUE_CG_RECT, (&raw mut rect).cast()) }
                .then_some(rect)
        })
        .filter(|rect| rect.width > 0.0 && rect.height > 0.0);
    let text_left = (caret.location > 0)
        .then(|| bounds_for_range(element, one_character(0)))
        .flatten()
        .filter(|rect| rect.height > 0.0)
        .map(|rect| rect.x);
    let (font, color) = (caret.location > 0)
        .then(|| text_style(element, one_character(caret.location - 1)))
        .flatten()
        .unwrap_or_default();
    FieldLook {
        multiline,
        frame,
        text_left,
        follows,
        font,
        color,
    }
}

type TextStyle = (Option<(String, f64)>, Option<(f64, f64, f64)>);

/// The font and colour of the character in `range`.
fn text_style(element: &CfObject, range: CfRange) -> Option<TextStyle> {
    let value = parameterized_value(element, c"AXAttributedStringForRange", range).ok()?;
    // SAFETY: The types of the string and of each attribute are checked before they are read,
    // and `value` keeps them alive.
    unsafe {
        if CFGetTypeID(value.0) != CFAttributedStringGetTypeID()
            || CFAttributedStringGetLength(value.0) < 1
        {
            return None;
        }
        let attribute = |name: &std::ffi::CStr| {
            let name = CfObject(cf_string_literal(name).ok()?);
            let found = CFAttributedStringGetAttribute(value.0, 0, name.0, ptr::null_mut());
            (!found.is_null()).then_some(found)
        };
        let font = attribute(c"AXFont").and_then(|font| {
            if CFGetTypeID(font) != CFDictionaryGetTypeID() {
                return None;
            }
            let entry = |name: &std::ffi::CStr| {
                let name = CfObject(cf_string_literal(name).ok()?);
                let found = CFDictionaryGetValue(font, name.0);
                (!found.is_null()).then_some(found)
            };
            let name = cf_string(entry(c"AXFontName")?).ok()?;
            let size = entry(c"AXFontSize")?;
            if CFGetTypeID(size) != CFNumberGetTypeID() {
                return None;
            }
            let mut points = 0.0_f64;
            CFNumberGetValue(size, CF_NUMBER_DOUBLE, (&raw mut points).cast())
                .then_some((name, points))
        });
        let color = attribute(c"AXForegroundColor").and_then(|color| {
            if CFGetTypeID(color) != CGColorGetTypeID() {
                return None;
            }
            let color = &*color.cast::<objc2_core_graphics::CGColor>();
            let color = objc2_app_kit::NSColor::colorWithCGColor(color)?
                .colorUsingColorSpace(&objc2_app_kit::NSColorSpace::sRGBColorSpace())?;
            Some((
                color.redComponent(),
                color.greenComponent(),
                color.blueComponent(),
            ))
        });
        Some((font, color))
    }
}

fn capture_selected_text() -> Result<String> {
    // SAFETY: The create/copy APIs return retained Core Foundation objects.
    let system = bounded_element(
        unsafe { AXUIElementCreateSystemWide() },
        "could not inspect the focused application",
        "could not bound communication with the focused application",
    )?;
    let focused = copy_attribute(
        &system,
        c"AXFocusedUIElement",
        "no element has keyboard focus",
    )?;
    if unsafe { AXUIElementSetMessagingTimeout(focused.0, 0.25) } != 0 {
        return Err(eyre!(
            "could not bound communication with the focused element"
        ));
    }
    let role = optional_string(&focused, c"AXRole").unwrap_or_default();
    let subrole = optional_string(&focused, c"AXSubrole").unwrap_or_default();
    if role == "AXSecureTextField" || subrole == "AXSecureTextField" {
        return Err(eyre!("the focused field is a password field"));
    }
    let value = copy_attribute(&focused, c"AXSelectedText", "nothing is selected")?;
    cf_string(value.0)
}

fn capture_focused_value(limit: usize) -> Result<FieldText> {
    // SAFETY: The create/copy APIs return retained Core Foundation objects.
    let system = bounded_element(
        unsafe { AXUIElementCreateSystemWide() },
        "could not inspect the focused application",
        "could not bound communication with the focused application",
    )?;
    let focused = copy_attribute(
        &system,
        c"AXFocusedUIElement",
        "no element has keyboard focus",
    )?;
    if unsafe { AXUIElementSetMessagingTimeout(focused.0, 0.25) } != 0 {
        return Err(eyre!(
            "could not bound communication with the focused element"
        ));
    }
    let role = optional_string(&focused, c"AXRole").unwrap_or_default();
    let subrole = optional_string(&focused, c"AXSubrole").unwrap_or_default();
    if role == "AXSecureTextField" || subrole == "AXSecureTextField" {
        return Err(eyre!("the focused field is a password field"));
    }
    let mut pid = 0;
    unsafe { AXUIElementGetPid(focused.0, &mut pid) };
    let element = unsafe { CFHash(focused.0) };
    let value = copy_attribute(&focused, c"AXValue", "the focused element has no value")?;
    if unsafe { CFGetTypeID(value.0) } != unsafe { CFStringGetTypeID() } {
        return Err(eyre!("the focused element's value is not text"));
    }
    if unsafe { CFStringGetLength(value.0.cast()) } as usize > limit {
        return Err(eyre!("the focused field holds too much text"));
    }
    Ok(FieldText {
        pid,
        element,
        text: cf_string(value.0)?,
    })
}

fn string_for_range(element: &CfObject, range: CfRange) -> Result<String> {
    let value = parameterized_value(element, c"AXStringForRange", range)?;
    cf_string(value.0)
}

fn bounds_for_range(element: &CfObject, range: CfRange) -> Option<ScreenRect> {
    let value = parameterized_value(element, c"AXBoundsForRange", range).ok()?;
    let mut rect = ScreenRect::default();
    unsafe { AXValueGetValue(value.0, AX_VALUE_CG_RECT, (&raw mut rect).cast()) }.then_some(rect)
}

fn parameterized_value(
    element: &CfObject,
    attribute: &std::ffi::CStr,
    range: CfRange,
) -> Result<CfObject> {
    let parameter = unsafe { AXValueCreate(AX_VALUE_CF_RANGE, (&raw const range).cast()) };
    if parameter.is_null() {
        return Err(eyre!("could not describe the text range"));
    }
    let parameter = CfObject(parameter);
    let attribute = CfObject(cf_string_literal(attribute)?);
    let mut value = ptr::null();
    let status = unsafe {
        AXUIElementCopyParameterizedAttributeValue(element.0, attribute.0, parameter.0, &mut value)
    };
    if status != 0 || value.is_null() {
        return Err(eyre!("the focused element does not answer for the range"));
    }
    Ok(CfObject(value))
}

fn cf_string_literal(value: &std::ffi::CStr) -> Result<CfStringRef> {
    let string =
        unsafe { CFStringCreateWithCString(ptr::null(), value.as_ptr(), CF_STRING_ENCODING_UTF8) };
    (!string.is_null())
        .then_some(string)
        .ok_or_else(|| eyre!("could not create an Accessibility attribute name"))
}

fn cf_string(value: CfTypeRef) -> Result<String> {
    if unsafe { CFGetTypeID(value) } != unsafe { CFStringGetTypeID() } {
        return Err(eyre!("the accessibility value has an unsupported type"));
    }
    let value = value.cast();
    let length = unsafe { CFStringGetLength(value) };
    let capacity = unsafe { CFStringGetMaximumSizeForEncoding(length, CF_STRING_ENCODING_UTF8) }
        .saturating_add(1);
    let mut bytes = vec![0_u8; capacity as usize];
    if !unsafe {
        CFStringGetCString(
            value,
            bytes.as_mut_ptr().cast(),
            capacity,
            CF_STRING_ENCODING_UTF8,
        )
    } {
        return Err(eyre!("could not decode the accessibility text"));
    }
    let length = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    bytes.truncate(length);
    String::from_utf8(bytes).map_err(Into::into)
}
