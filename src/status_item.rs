use std::cell::RefCell;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use color_eyre::eyre::{Result, eyre};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, msg_send, sel};
use objc2_app_kit::{NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem};
use objc2_foundation::{MainThreadMarker, NSData, NSObject, NSSize, NSString};

use crate::app_settings::AppSettings;
use crate::transcription_models::{MODELS, ModelDefinition, TranscriptionModelId, language_name};
use crate::transcription_preparation::PreparationStatus;

/// The menu's icons, by their names in macOS.
mod icons {
    pub const TAKE_NOTES: &str = "square.and.pencil";
    pub const STOP: &str = "stop.circle";
    pub const PAST_NOTES: &str = "clock.arrow.circlepath";
    pub const PASTE: &str = "doc.on.clipboard";
    pub const LANGUAGES: &str = "globe";
    pub const MICROPHONE: &str = "mic";
    pub const SHORTCUTS: &str = "keyboard";
    pub const SETTINGS: &str = "gearshape";
    pub const MODEL: &str = "waveform";
    pub const UPDATES: &str = "arrow.down.circle";
    pub const QUIT: &str = "power";

    #[cfg(test)]
    pub const ALL: [&str; 11] = [
        TAKE_NOTES, STOP, PAST_NOTES, PASTE, LANGUAGES, MICROPHONE, SHORTCUTS, SETTINGS, MODEL,
        UPDATES, QUIT,
    ];
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusItemAction {
    ToggleMeetingNotes,
    OpenNotetaker,
    /// Index into the Past Notes submenu; resolve with [`note_id`].
    OpenNote(isize),
    /// Auto-detect, main language, second language.
    SetLanguage(isize),
    /// Index into the Microphone submenu; -1 is the system default.
    SetMicrophone(isize),
    OpenShortcuts,
    OpenSettings,
    OpenModels,
    SelectModel(TranscriptionModelId),
    CancelModelPreparation,
    PasteLast,
    CheckForUpdates,
    Quit,
}

#[derive(Debug)]
struct StatusItemTargetIvars {
    actions: SyncSender<StatusItemAction>,
}

objc2::define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = StatusItemTargetIvars]
    struct StatusItemTarget;

    unsafe impl NSObjectProtocol for StatusItemTarget {}

    impl StatusItemTarget {
        #[unsafe(method(toggleMeetingNotes:))]
        fn toggle_meeting_notes(&self, _sender: &AnyObject) {
            let _ = self.ivars().actions.try_send(StatusItemAction::ToggleMeetingNotes);
        }

        #[unsafe(method(openNotetaker:))]
        fn open_notetaker(&self, _sender: &AnyObject) {
            let _ = self.ivars().actions.try_send(StatusItemAction::OpenNotetaker);
        }

        #[unsafe(method(openNote:))]
        fn open_note(&self, sender: &NSMenuItem) {
            let _ = self.ivars().actions.try_send(StatusItemAction::OpenNote(sender.tag()));
        }

        #[unsafe(method(setLanguage:))]
        fn set_language(&self, sender: &NSMenuItem) {
            let _ = self.ivars().actions.try_send(StatusItemAction::SetLanguage(sender.tag()));
        }

        #[unsafe(method(setMicrophone:))]
        fn set_microphone(&self, sender: &NSMenuItem) {
            let _ = self.ivars().actions.try_send(StatusItemAction::SetMicrophone(sender.tag()));
        }

        #[unsafe(method(openShortcuts:))]
        fn open_shortcuts(&self, _sender: &AnyObject) {
            let _ = self.ivars().actions.try_send(StatusItemAction::OpenShortcuts);
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: &AnyObject) {
            let _ = self.ivars().actions.try_send(StatusItemAction::OpenSettings);
        }

        #[unsafe(method(openModels:))]
        fn open_models(&self, _sender: &AnyObject) {
            let _ = self.ivars().actions.try_send(StatusItemAction::OpenModels);
        }

        #[unsafe(method(selectModel:))]
        fn select_model(&self, sender: &NSMenuItem) {
            if let Some(model) = model_from_tag(sender.tag()) {
                let _ = self.ivars().actions.try_send(StatusItemAction::SelectModel(model));
            }
        }

        #[unsafe(method(cancelModelPreparation:))]
        fn cancel_model_preparation(&self, _sender: &AnyObject) {
            let _ = self.ivars().actions.try_send(StatusItemAction::CancelModelPreparation);
        }

        #[unsafe(method(pasteLast:))]
        fn paste_last(&self, _sender: &AnyObject) {
            let _ = self.ivars().actions.try_send(StatusItemAction::PasteLast);
        }

        #[unsafe(method(checkForUpdates:))]
        fn check_for_updates(&self, _sender: &AnyObject) {
            let _ = self
                .ivars()
                .actions
                .try_send(StatusItemAction::CheckForUpdates);
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: &AnyObject) {
            let _ = self.ivars().actions.try_send(StatusItemAction::Quit);
        }
    }
);

impl StatusItemTarget {
    fn new(actions: SyncSender<StatusItemAction>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(StatusItemTargetIvars { actions });
        unsafe { msg_send![super(this), init] }
    }
}

struct StatusItemController {
    _item: Retained<NSStatusItem>,
    _menu: Retained<NSMenu>,
    _target: Retained<StatusItemTarget>,
    meeting_item: Retained<NSMenuItem>,
    notes_menu: Retained<NSMenu>,
    languages_menu: Retained<NSMenu>,
    microphones_menu: Retained<NSMenu>,
    extras: Option<MenuExtras>,
    model_items: Vec<(TranscriptionModelId, Retained<NSMenuItem>)>,
    model_empty: Retained<NSMenuItem>,
    model_preparing: Retained<NSMenuItem>,
    model_cancel: Retained<NSMenuItem>,
    model_error: Retained<NSMenuItem>,
}

thread_local! {
    static STATUS_ITEM: RefCell<Option<StatusItemController>> = const { RefCell::new(None) };
}

pub fn install() -> Result<Receiver<StatusItemAction>> {
    let mtm =
        MainThreadMarker::new().ok_or_else(|| eyre!("status item requires the main thread"))?;
    let (actions, receiver) = sync_channel(8);
    let target = StatusItemTarget::new(actions, mtm);
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Hello"));

    let meeting_item = add_item(
        &menu,
        &target,
        "Take Meeting Notes",
        sel!(toggleMeetingNotes:),
        mtm,
    );
    set_icon(&meeting_item, icons::TAKE_NOTES);
    let notes_menu = add_submenu(&menu, "Past Notes", icons::PAST_NOTES, mtm);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let paste_item = add_item(
        &menu,
        &target,
        "Paste Last Dictation",
        sel!(pasteLast:),
        mtm,
    );
    set_icon(&paste_item, icons::PASTE);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let languages_menu = add_submenu(&menu, "Languages", icons::LANGUAGES, mtm);
    let microphones_menu = add_submenu(&menu, "Microphone", icons::MICROPHONE, mtm);
    let shortcuts_item = add_item(&menu, &target, "Shortcuts…", sel!(openShortcuts:), mtm);
    set_icon(&shortcuts_item, icons::SHORTCUTS);
    let settings_item = add_item(&menu, &target, "Settings…", sel!(openSettings:), mtm);
    set_icon(&settings_item, icons::SETTINGS);
    let models = NSMenu::initWithTitle(
        NSMenu::alloc(mtm),
        &NSString::from_str("Transcription Model"),
    );
    models.setAutoenablesItems(false);
    let heading = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Transcription Model"),
            None,
            &NSString::new(),
        )
    };
    set_icon(&heading, icons::MODEL);
    heading.setSubmenu(Some(&models));
    menu.addItem(&heading);
    let model_items = MODELS
        .iter()
        .enumerate()
        .filter(|(_, model)| model.listed())
        .map(|(index, model)| {
            let item = add_item(&models, &target, model.name, sel!(selectModel:), mtm);
            item.setTag(index as isize);
            item.setHidden(true);
            (model.id, item)
        })
        .collect();
    let model_empty = add_item(
        &models,
        &target,
        "No downloaded models",
        sel!(openModels:),
        mtm,
    );
    model_empty.setEnabled(false);
    models.addItem(&NSMenuItem::separatorItem(mtm));
    let model_preparing = add_item(&models, &target, "Preparing model…", sel!(openModels:), mtm);
    model_preparing.setEnabled(false);
    model_preparing.setHidden(true);
    let model_cancel = add_item(
        &models,
        &target,
        "Cancel Model Switch",
        sel!(cancelModelPreparation:),
        mtm,
    );
    model_cancel.setHidden(true);
    let model_error = add_item(
        &models,
        &target,
        "Model switch failed — open Settings…",
        sel!(openModels:),
        mtm,
    );
    model_error.setHidden(true);
    add_item(&models, &target, "Manage Models…", sel!(openModels:), mtm);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    // Hidden when updates are turned off; see `sparkle::updates_managed`.
    if !crate::sparkle::updates_managed() {
        let updates_item = add_item(
            &menu,
            &target,
            "Check for Updates…",
            sel!(checkForUpdates:),
            mtm,
        );
        set_icon(&updates_item, icons::UPDATES);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    let quit_item = add_item(&menu, &target, "Quit Hello", sel!(quit:), mtm);
    set_icon(&quit_item, icons::QUIT);

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(-2.0);
    let button = item
        .button(mtm)
        .ok_or_else(|| eyre!("status item button is unavailable"))?;
    // Hello's own mark (branding/make-icon.py), drawn at 2x and tinted by macOS.
    let symbol = NSImage::initWithData(
        NSImage::alloc(),
        &NSData::with_bytes(include_bytes!("../branding/StatusIcon.png")),
    )
    .ok_or_else(|| eyre!("Hello status icon is unavailable"))?;
    symbol.setSize(NSSize::new(19.0, 16.0));
    symbol.setTemplate(true);
    symbol.setAccessibilityDescription(Some(&NSString::from_str("Hello")));
    button.setImage(Some(&symbol));
    item.setMenu(Some(&menu));

    STATUS_ITEM.with(|status_item| {
        *status_item.borrow_mut() = Some(StatusItemController {
            _item: item,
            _menu: menu,
            _target: target,
            meeting_item,
            notes_menu,
            languages_menu,
            microphones_menu,
            extras: None,
            model_items,
            model_empty,
            model_preparing,
            model_cancel,
            model_error,
        });
    });
    Ok(receiver)
}

fn add_item(
    menu: &NSMenu,
    target: &StatusItemTarget,
    title: &str,
    action: Sel,
    mtm: MainThreadMarker,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(action),
            &NSString::new(),
        )
    };
    unsafe { item.setTarget(Some(target)) };
    menu.addItem(&item);
    item
}

/// Puts one of macOS's own symbols in front of a menu item.
fn set_icon(item: &NSMenuItem, symbol: &str) {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(symbol),
        None,
    );
    item.setImage(image.as_deref());
}

fn add_submenu(
    menu: &NSMenu,
    title: &str,
    symbol: &str,
    mtm: MainThreadMarker,
) -> Retained<NSMenu> {
    let submenu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
    submenu.setAutoenablesItems(false);
    let heading = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            None,
            &NSString::new(),
        )
    };
    set_icon(&heading, symbol);
    heading.setSubmenu(Some(&submenu));
    menu.addItem(&heading);
    submenu
}

/// Live state behind the Notetaker, Languages and Microphone menus.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MenuExtras {
    pub recording: bool,
    pub busy: bool,
    /// Recent notes as (id, title).
    pub notes: Vec<(String, String)>,
    /// None when the second language is switched off.
    pub routing: Option<crate::app_settings::LanguageRouting>,
    pub main_language: String,
    pub second_language: String,
    pub microphones: Vec<String>,
    pub microphone: Option<String>,
}

/// Rebuilds the dynamic menus when their state changed.
pub fn update_extras(extras: MenuExtras) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    STATUS_ITEM.with(|controller| {
        let mut controller = controller.borrow_mut();
        let Some(controller) = controller.as_mut() else {
            return;
        };
        if controller.extras.as_ref() == Some(&extras) {
            return;
        }
        let target = &controller._target;
        controller
            .meeting_item
            .setTitle(&NSString::from_str(if extras.recording {
                "Stop & Save Meeting Notes"
            } else if extras.busy {
                "Saving Meeting Notes…"
            } else {
                "Take Meeting Notes"
            }));
        set_icon(
            &controller.meeting_item,
            if extras.recording {
                icons::STOP
            } else {
                icons::TAKE_NOTES
            },
        );
        controller.meeting_item.setEnabled(!extras.busy);

        controller.notes_menu.removeAllItems();
        for (index, (_, title)) in extras.notes.iter().enumerate() {
            let item = add_item(&controller.notes_menu, target, title, sel!(openNote:), mtm);
            item.setTag(index as isize);
        }
        if extras.notes.is_empty() {
            let empty = add_item(
                &controller.notes_menu,
                target,
                "No notes yet",
                sel!(openNotetaker:),
                mtm,
            );
            empty.setEnabled(false);
        }
        controller
            .notes_menu
            .addItem(&NSMenuItem::separatorItem(mtm));
        add_item(
            &controller.notes_menu,
            target,
            "Open Notetaker…",
            sel!(openNotetaker:),
            mtm,
        );

        controller.languages_menu.removeAllItems();
        use crate::app_settings::LanguageRouting;
        for (index, (routing, title)) in [
            (LanguageRouting::Auto, "Auto-detect".to_string()),
            (LanguageRouting::Main, extras.main_language.clone()),
            (LanguageRouting::Second, extras.second_language.clone()),
        ]
        .into_iter()
        .enumerate()
        {
            let item = add_item(
                &controller.languages_menu,
                target,
                &title,
                sel!(setLanguage:),
                mtm,
            );
            item.setTag(index as isize);
            let selected = match extras.routing {
                Some(current) => current == routing,
                None => routing == LanguageRouting::Main,
            };
            item.setState(if selected { 1 } else { 0 });
        }

        controller.microphones_menu.removeAllItems();
        let automatic = add_item(
            &controller.microphones_menu,
            target,
            "Automatic",
            sel!(setMicrophone:),
            mtm,
        );
        automatic.setTag(-1);
        automatic.setState(if extras.microphone.is_none() { 1 } else { 0 });
        controller
            .microphones_menu
            .addItem(&NSMenuItem::separatorItem(mtm));
        for (index, name) in extras.microphones.iter().enumerate() {
            let item = add_item(
                &controller.microphones_menu,
                target,
                name,
                sel!(setMicrophone:),
                mtm,
            );
            item.setTag(index as isize);
            item.setState(if extras.microphone.as_deref() == Some(name) {
                1
            } else {
                0
            });
        }
        controller.extras = Some(extras);
    });
}

/// The meeting behind a Past Notes menu tag.
pub fn note_id(tag: isize) -> Option<String> {
    STATUS_ITEM.with(|controller| {
        let controller = controller.borrow();
        let extras = controller.as_ref()?.extras.as_ref()?;
        extras
            .notes
            .get(usize::try_from(tag).ok()?)
            .map(|(id, _)| id.clone())
    })
}

/// The device behind a Microphone menu tag; `Some(None)` is Automatic.
pub fn microphone_choice(tag: isize) -> Option<Option<String>> {
    if tag < 0 {
        return Some(None);
    }
    STATUS_ITEM.with(|controller| {
        let controller = controller.borrow();
        let extras = controller.as_ref()?.extras.as_ref()?;
        extras
            .microphones
            .get(usize::try_from(tag).ok()?)
            .map(|name| Some(name.clone()))
    })
}

#[derive(Debug, Eq, PartialEq)]
struct ModelMenuEntry {
    model: TranscriptionModelId,
    title: String,
    selected: bool,
    enabled: bool,
}

fn model_from_tag(tag: isize) -> Option<TranscriptionModelId> {
    MODELS
        .get(usize::try_from(tag).ok()?)
        .filter(|model| model.listed())
        .map(|model| model.id)
}

fn model_menu_entries(
    settings: &AppSettings,
    preparing: bool,
    installed: impl Fn(&ModelDefinition, &str) -> bool,
) -> Vec<ModelMenuEntry> {
    MODELS
        .iter()
        .filter(|model| model.listed())
        .filter_map(|model| {
            let selection = settings.transcription_for_model(model.id);
            installed(model, &selection.language).then(|| ModelMenuEntry {
                model: model.id,
                title: format!("{} · {}", model.name, language_name(&selection.language)),
                selected: model.id == settings.transcription.model,
                enabled: !preparing && model.id != settings.transcription.model,
            })
        })
        .collect()
}

/// Shows or hides the Hello icon in the menu bar without uninstalling its menu.
pub fn set_visible(visible: bool) {
    STATUS_ITEM.with(|controller| {
        if let Some(controller) = controller.borrow().as_ref() {
            controller._item.setVisible(visible);
        }
    });
}

/// Whether the menu bar item exists at all. When installing it failed, the
/// Dock icon stays visible so Hello is never unreachable by accident.
pub fn installed() -> bool {
    STATUS_ITEM.with(|controller| controller.borrow().is_some())
}

pub fn update_transcription(settings: &AppSettings, status: &PreparationStatus) {
    STATUS_ITEM.with(|controller| {
        let controller = controller.borrow();
        let Some(controller) = controller.as_ref() else {
            return;
        };
        let entries = model_menu_entries(
            settings,
            status.model.is_some(),
            crate::transcription_models::is_installed,
        );
        for (model, item) in &controller.model_items {
            let entry = entries.iter().find(|entry| entry.model == *model);
            item.setHidden(entry.is_none());
            if let Some(entry) = entry {
                item.setTitle(&NSString::from_str(&entry.title));
                item.setState(if entry.selected { 1 } else { 0 });
                item.setEnabled(entry.enabled);
            }
        }
        controller.model_empty.setHidden(!entries.is_empty());
        controller.model_preparing.setHidden(status.model.is_none());
        controller.model_cancel.setHidden(status.model.is_none());
        if let Some(model) = status.model {
            controller
                .model_preparing
                .setTitle(&NSString::from_str(&format!(
                    "Preparing {}…",
                    crate::transcription_models::definition(model).name,
                )));
        }
        controller.model_error.setHidden(status.error.is_none());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcription_models::TranscriptionSelection;

    #[test]
    fn every_menu_icon_exists_in_macos() {
        for symbol in icons::ALL {
            let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(symbol),
                None,
            );
            assert!(image.is_some(), "{symbol}");
        }
    }

    #[test]
    fn model_menu_only_lists_downloaded_models_with_their_remembered_language() {
        let mut settings = AppSettings::default();
        settings.remember_transcription(TranscriptionSelection {
            model: TranscriptionModelId::WhisperLargeV3Turbo,
            language: "fr".into(),
            recognition_hints: String::new(),
        });
        settings.remember_transcription(TranscriptionSelection::default());
        let installed = |model: &ModelDefinition, _: &str| {
            matches!(
                model.id,
                TranscriptionModelId::ParakeetUnifiedEnglish
                    | TranscriptionModelId::WhisperLargeV3Turbo
            )
        };
        let entries = model_menu_entries(&settings, false, installed);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "Parakeet Unified English · English");
        assert!(entries[0].selected);
        assert!(!entries[0].enabled);
        assert_eq!(entries[1].title, "Whisper large-v3-turbo · French");
        assert!(!entries[1].selected);
        assert!(entries[1].enabled);
        let preparing = model_menu_entries(&settings, true, installed);
        assert!(preparing.iter().all(|entry| !entry.enabled));
        assert!(
            preparing[0].selected,
            "preparing must not mark the candidate selected"
        );
        assert!(model_menu_entries(&settings, false, |_, _| false).is_empty());
    }

    #[test]
    fn menu_tags_only_resolve_available_catalog_models() {
        assert_eq!(model_from_tag(-1), None);
        assert_eq!(model_from_tag(MODELS.len() as isize), None);
        for (index, model) in MODELS.iter().enumerate() {
            assert_eq!(
                model_from_tag(index as isize),
                model.listed().then_some(model.id)
            );
        }
    }
}
