//! Who else uses a shortcut picked in Hello: macOS's own keyboard shortcuts and the menu
//! shortcuts of the apps that are open. Hello only reads these; it never changes a
//! shortcut that belongs to macOS or to another app.
//!
//! Global shortcuts that other apps keep to themselves (outside their menus) can't be
//! seen: macOS gives no way to list them.

use std::time::Duration;

use crate::app_settings::{
    COMMAND_KEY_MASK, CONTROL_KEY_MASK, FUNCTION_KEY_MASK, HotkeyBinding, HotkeyModifiers,
    OPTION_KEY_MASK, SHIFT_KEY_MASK,
};

/// Something else that answers to the same keys.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Clash {
    /// "macOS", or the app's name.
    pub owner: String,
    /// What the keys do there, for example "Copy picture of selected area".
    pub action: String,
}

impl Clash {
    pub fn is_macos(&self) -> bool {
        self.owner == "macOS"
    }
}

/// Everything else that uses `binding`, macOS first. Slow (it asks each open app for its
/// menus), so call it away from the window's thread.
pub fn find(binding: &HotkeyBinding) -> Vec<Clash> {
    let mut clashes = Vec::new();
    if let Some(preferences) = macos_shortcut_preferences() {
        clashes.extend(macos_clashes(&preferences, binding));
    }
    if is_fn_alone(binding)
        && let Some(action) = fn_key_action()
    {
        clashes.push(Clash {
            owner: "macOS".into(),
            action: action.into(),
        });
    }
    if binding.key.is_some() {
        clashes.extend(menu_clashes(binding));
    }
    clashes
}

/// macOS's keyboard shortcuts (System Settings › Keyboard › Keyboard Shortcuts), read from
/// its preferences without changing them.
pub fn macos_shortcut_preferences() -> Option<serde_json::Value> {
    let output = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(
            "/usr/bin/defaults export com.apple.symbolichotkeys - \
             | /usr/bin/plutil -convert json -o - -",
        )
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

/// Every enabled macOS shortcut as (id, key code, modifier bits).
pub fn macos_shortcuts(preferences: &serde_json::Value) -> Vec<(u32, u16, u64)> {
    let Some(shortcuts) = preferences
        .get("AppleSymbolicHotKeys")
        .and_then(|value| value.as_object())
    else {
        return Vec::new();
    };
    shortcuts
        .iter()
        .filter_map(|(id, shortcut)| {
            let enabled = match shortcut.get("enabled") {
                Some(serde_json::Value::Bool(enabled)) => *enabled,
                Some(value) => value.as_u64() == Some(1),
                None => false,
            };
            if !enabled {
                return None;
            }
            let parameters = shortcut.pointer("/value/parameters")?.as_array()?;
            let code = u16::try_from(parameters.get(1)?.as_u64()?).ok()?;
            let modifiers = parameters.get(2)?.as_u64()?;
            Some((id.parse().ok()?, code, modifiers))
        })
        .collect()
}

fn macos_clashes(preferences: &serde_json::Value, binding: &HotkeyBinding) -> Vec<Clash> {
    let Some(key) = &binding.key else {
        return Vec::new();
    };
    // macOS adds the Fn bit to arrows and function keys on its own; compare without it.
    let wanted = modifier_mask(binding.modifiers) & !FUNCTION_KEY_MASK;
    let mut clashes: Vec<Clash> = macos_shortcuts(preferences)
        .into_iter()
        .filter(|(_, code, modifiers)| {
            *code == key.code && modifiers & MODIFIER_BITS & !FUNCTION_KEY_MASK == wanted
        })
        .map(|(id, _, _)| Clash {
            owner: "macOS".into(),
            action: macos_shortcut_name(id).into(),
        })
        .collect();
    clashes.dedup();
    clashes
}

const MODIFIER_BITS: u64 =
    SHIFT_KEY_MASK | CONTROL_KEY_MASK | OPTION_KEY_MASK | COMMAND_KEY_MASK | FUNCTION_KEY_MASK;

/// The modifier bits a binding needs, in the form macOS stores shortcuts.
fn modifier_mask(modifiers: HotkeyModifiers) -> u64 {
    let mut mask = 0;
    if modifiers.control.is_some() {
        mask |= CONTROL_KEY_MASK;
    }
    if modifiers.option.is_some() {
        mask |= OPTION_KEY_MASK;
    }
    if modifiers.shift.is_some() {
        mask |= SHIFT_KEY_MASK;
    }
    if modifiers.command.is_some() {
        mask |= COMMAND_KEY_MASK;
    }
    if modifiers.function {
        mask |= FUNCTION_KEY_MASK;
    }
    mask
}

/// The names System Settings shows. Unknown ids get a general name.
fn macos_shortcut_name(id: u32) -> &'static str {
    match id {
        7 => "Move focus to the menu bar",
        8 => "Move focus to the Dock",
        9 => "Move focus to active or next window",
        10 => "Move focus to window toolbar",
        11 => "Move focus to floating window",
        12 => "Turn keyboard access on or off",
        13 => "Change the way Tab moves focus",
        15 => "Turn zoom on or off",
        17 => "Zoom in",
        19 => "Zoom out",
        21 => "Invert colors",
        23 => "Turn image smoothing on or off",
        25 => "Increase contrast",
        26 => "Decrease contrast",
        27 => "Move focus to next window",
        28 => "Save picture of screen as a file",
        29 => "Copy picture of screen to the clipboard",
        30 => "Save picture of selected area as a file",
        31 => "Copy picture of selected area to the clipboard",
        32 => "Mission Control",
        33 => "Application windows",
        36 => "Show Desktop",
        52 => "Turn Dock hiding on or off",
        57 => "Move focus to status menus",
        59 => "Turn VoiceOver on or off",
        60 => "Select the previous input source",
        61 => "Select next source in Input menu",
        64 => "Show Spotlight search",
        65 => "Show Finder search window",
        70 => "Look up in Dictionary",
        79 => "Move left a space",
        81 => "Move right a space",
        98 => "Show Help menu",
        118 => "Switch to Desktop 1",
        119 => "Switch to Desktop 2",
        120 => "Switch to Desktop 3",
        121 => "Switch to Desktop 4",
        122 => "Switch to Desktop 5",
        123 => "Switch to Desktop 6",
        124 => "Switch to Desktop 7",
        125 => "Switch to Desktop 8",
        126 => "Switch to Desktop 9",
        160 => "Show Launchpad",
        162 => "Show Accessibility controls",
        163 => "Show Notification Center",
        175 => "Turn Do Not Disturb on or off",
        181 => "Save picture of the Touch Bar as a file",
        182 => "Copy picture of the Touch Bar to the clipboard",
        184 => "Screenshot and recording options",
        190 => "Quick Note",
        222 => "Turn Stage Manager on or off",
        _ => "a keyboard shortcut",
    }
}

fn is_fn_alone(binding: &HotkeyBinding) -> bool {
    binding.key.is_none()
        && binding.modifiers.function
        && binding.modifiers.control.is_none()
        && binding.modifiers.option.is_none()
        && binding.modifiers.shift.is_none()
        && binding.modifiers.command.is_none()
}

/// What macOS does when Fn (🌐) is pressed, when the owner chose something.
fn fn_key_action() -> Option<&'static str> {
    let output = std::process::Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.HIToolbox", "AppleFnUsageType"])
        .output()
        .ok()?;
    let value: u8 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .ok()?;
    fn_usage_name(value)
}

fn fn_usage_name(value: u8) -> Option<&'static str> {
    match value {
        1 => Some("Press \u{1f310} key to change input source"),
        2 => Some("Press \u{1f310} key to show Emoji & Symbols"),
        3 => Some("Press \u{1f310} key to start Dictation"),
        _ => None,
    }
}

fn menu_clashes(binding: &HotkeyBinding) -> Vec<Clash> {
    let own = std::process::id() as i32;
    let mut read = 0;
    let mut apps = 0;
    let clashes = running_apps()
        .into_iter()
        .filter(|(pid, _)| *pid != own)
        .filter_map(|(pid, name)| {
            let shortcuts = crate::accessibility::menu_shortcuts(pid, Duration::from_millis(1500));
            apps += 1;
            read += shortcuts.len();
            let shortcut = shortcuts
                .into_iter()
                .find(|shortcut| menu_shortcut_matches(shortcut, binding))?;
            Some(Clash {
                owner: name,
                action: shortcut.path,
            })
        })
        .collect();
    tracing::info!(
        apps,
        menu_shortcuts = read,
        "read the menu shortcuts of open apps"
    );
    clashes
}

/// Open apps with a Dock icon, as (pid, name).
fn running_apps() -> Vec<(i32, String)> {
    use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};
    objc2::rc::autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .runningApplications()
            .iter()
            .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular)
            .filter_map(|app| {
                let name = app.localizedName()?.to_string();
                Some((app.processIdentifier(), name))
            })
            .collect()
    })
}

fn menu_shortcut_matches(
    shortcut: &crate::accessibility::MenuShortcut,
    binding: &HotkeyBinding,
) -> bool {
    let Some(key) = &binding.key else {
        return false;
    };
    let same_key = match (shortcut.key_code, &shortcut.character) {
        (Some(code), _) => code == key.code,
        (None, Some(character)) => {
            character.eq_ignore_ascii_case(&key.label)
                || character
                    .chars()
                    .next()
                    .filter(|_| character.chars().count() == 1)
                    .and_then(|c| crate::keyboard::key_code_for(c.to_ascii_lowercase()).ok())
                    == Some(key.code)
        }
        (None, None) => false,
    };
    same_key && menu_modifier_mask(shortcut.modifiers) == modifier_mask(binding.modifiers)
}

/// `kAXMenuItemModifier…` bits as macOS modifier bits. Command is on unless bit 8 says no.
fn menu_modifier_mask(bits: u8) -> u64 {
    let mut mask = 0;
    if bits & 1 != 0 {
        mask |= SHIFT_KEY_MASK;
    }
    if bits & 2 != 0 {
        mask |= OPTION_KEY_MASK;
    }
    if bits & 4 != 0 {
        mask |= CONTROL_KEY_MASK;
    }
    if bits & 8 == 0 {
        mask |= COMMAND_KEY_MASK;
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accessibility::MenuShortcut;
    use crate::app_settings::{HotkeyKey, ModifierSide, modifiers_from_flags};

    fn binding(flags: u64, code: u16, label: &str) -> HotkeyBinding {
        HotkeyBinding {
            modifiers: modifiers_from_flags(flags),
            key: Some(HotkeyKey {
                code,
                label: label.into(),
            }),
        }
    }

    #[test]
    fn names_the_macos_shortcut_that_uses_the_same_keys() {
        let preferences = serde_json::json!({
            "AppleSymbolicHotKeys": {
                "29": { "enabled": true, "value": { "parameters": [49, 18, 524288] } },
                "31": { "enabled": true, "value": { "parameters": [50, 19, 524288] } },
                "184": { "enabled": false, "value": { "parameters": [51, 20, 524288] } },
                "64": { "enabled": 1, "value": { "parameters": [32, 49, 1048576] } },
                "79": { "enabled": true, "value": { "parameters": [65535, 123, 8650752] } }
            }
        });
        let option_one = binding(OPTION_KEY_MASK, 18, "1");
        assert_eq!(
            macos_clashes(&preferences, &option_one),
            vec![Clash {
                owner: "macOS".into(),
                action: "Copy picture of screen to the clipboard".into(),
            }]
        );
        // A turned-off shortcut is not a clash.
        assert!(macos_clashes(&preferences, &binding(OPTION_KEY_MASK, 20, "3")).is_empty());
        // Extra or missing modifiers are different keys.
        assert!(
            macos_clashes(
                &preferences,
                &binding(OPTION_KEY_MASK | SHIFT_KEY_MASK, 18, "1")
            )
            .is_empty()
        );
        assert_eq!(
            macos_clashes(&preferences, &binding(COMMAND_KEY_MASK, 49, "Space"))[0].action,
            "Show Spotlight search"
        );
        // Arrow keys carry the Fn bit in macOS's preferences.
        assert_eq!(
            macos_clashes(&preferences, &binding(CONTROL_KEY_MASK, 123, "\u{2190}"))[0].action,
            "Move left a space"
        );
        // A shortcut without a key (hold ⌥) never matches a key shortcut.
        let hold = HotkeyBinding {
            modifiers: HotkeyModifiers::option(),
            key: None,
        };
        assert!(macos_clashes(&preferences, &hold).is_empty());
    }

    #[test]
    fn menu_shortcuts_match_on_key_and_exact_modifiers() {
        let paste_and_match = MenuShortcut {
            path: "Edit \u{203a} Paste and Match Style".into(),
            character: Some("V".into()),
            key_code: None,
            modifiers: 1 | 2,
        };
        let v = crate::keyboard::key_code_for('v').unwrap_or(9);
        assert!(menu_shortcut_matches(
            &paste_and_match,
            &binding(COMMAND_KEY_MASK | OPTION_KEY_MASK | SHIFT_KEY_MASK, v, "V")
        ));
        assert!(!menu_shortcut_matches(
            &paste_and_match,
            &binding(OPTION_KEY_MASK | SHIFT_KEY_MASK, v, "V")
        ));
        let no_command = MenuShortcut {
            path: "File \u{203a} New Note".into(),
            character: Some("M".into()),
            key_code: None,
            modifiers: 2 | 8,
        };
        let m = crate::keyboard::key_code_for('m').unwrap_or(46);
        assert!(menu_shortcut_matches(
            &no_command,
            &binding(OPTION_KEY_MASK, m, "M")
        ));
        let by_code = MenuShortcut {
            path: "View \u{203a} Enter Full Screen".into(),
            character: None,
            key_code: Some(3),
            modifiers: 4,
        };
        assert!(menu_shortcut_matches(
            &by_code,
            &binding(COMMAND_KEY_MASK | CONTROL_KEY_MASK, 3, "F")
        ));
    }

    #[test]
    fn fn_alone_is_checked_against_the_globe_key_setting() {
        let fn_alone = HotkeyBinding {
            modifiers: HotkeyModifiers {
                function: true,
                ..Default::default()
            },
            key: None,
        };
        assert!(is_fn_alone(&fn_alone));
        let option_alone = HotkeyBinding {
            modifiers: HotkeyModifiers {
                option: Some(ModifierSide::Either),
                ..Default::default()
            },
            key: None,
        };
        assert!(!is_fn_alone(&option_alone));
        assert_eq!(fn_usage_name(0), None);
        assert!(fn_usage_name(3).is_some_and(|name| name.contains("Dictation")));
    }
}
