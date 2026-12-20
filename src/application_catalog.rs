use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, OnceLock};

use color_eyre::eyre::{Result, eyre};
use gpui::{Image, ImageFormat};
use objc2::AnyThread;
use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSBitmapImageRepPropertyKey, NSCompositingOperation,
    NSDeviceRGBColorSpace, NSGraphicsContext, NSImage, NSImageInterpolation, NSWorkspace,
};
use objc2_foundation::{NSBundle, NSDictionary, NSFileManager, NSPoint, NSRect, NSSize, NSString};

#[derive(Clone, Debug)]
pub struct InstalledApplication {
    pub name: String,
    pub bundle_id: Option<String>,
    pub path: PathBuf,
    pub icon: Option<Arc<Image>>,
}

static APPLICATIONS: OnceLock<Vec<InstalledApplication>> = OnceLock::new();

pub fn discover() -> Vec<InstalledApplication> {
    APPLICATIONS.get_or_init(discover_uncached).clone()
}

fn discover_uncached() -> Vec<InstalledApplication> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    for root in application_roots() {
        collect_applications(&root, &mut paths, &mut seen);
    }
    let mut applications: Vec<_> = paths
        .into_iter()
        .filter_map(|path| metadata(&path).ok())
        .collect();
    normalize(&mut applications);
    applications
}

pub fn insert(applications: &mut Vec<InstalledApplication>, application: InstalledApplication) {
    applications.push(application);
    normalize(applications);
}

fn normalize(applications: &mut Vec<InstalledApplication>) {
    let mut identities = HashSet::new();
    applications.retain(|application| {
        identities.insert(
            application
                .bundle_id
                .clone()
                .unwrap_or_else(|| application.path.to_string_lossy().into_owned()),
        )
    });
    applications.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.path.cmp(&right.path))
    });
}

pub fn metadata(path: &Path) -> Result<InstalledApplication> {
    if path.extension().and_then(|extension| extension.to_str()) != Some("app") {
        return Err(eyre!("select a macOS .app bundle"));
    }
    autoreleasepool(|_| {
        let path_string = NSString::from_str(&path.to_string_lossy());
        let bundle = NSBundle::bundleWithPath(&path_string)
            .ok_or_else(|| eyre!("{} is not a readable application bundle", path.display()))?;
        let display_name = NSFileManager::defaultManager()
            .displayNameAtPath(&path_string)
            .to_string();
        let name = crate::context::strip_bundle_extension(&display_name).to_owned();
        let bundle_id = bundle
            .bundleIdentifier()
            .map(|identifier| identifier.to_string());
        // The icon of the app itself: a linked app (Safari) would get a shortcut arrow.
        let real_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let icon_path = NSString::from_str(&real_path.to_string_lossy());
        let native_icon = NSWorkspace::sharedWorkspace().iconForFile(&icon_path);
        let icon = rasterize_icon(&native_icon).map(Arc::new);
        Ok(InstalledApplication {
            name,
            bundle_id,
            path: path.to_owned(),
            icon,
        })
    })
}

fn application_roots() -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Library/CoreServices/Applications"),
    ];
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join("Applications"));
    }
    roots
}

fn collect_applications(directory: &Path, output: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let is_app = path.extension().and_then(|extension| extension.to_str()) == Some("app");
        // A link is followed only when it is an app itself, like Safari, which macOS keeps
        // elsewhere and links into /Applications. Linked folders are not searched.
        let linked_app = file_type.is_symlink() && is_app && path.is_dir();
        if !(file_type.is_dir() || linked_app)
            || path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with('.'))
        {
            continue;
        }
        if is_app {
            let identity = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen.insert(identity) {
                output.push(path);
            }
        } else {
            collect_applications(&path, output, seen);
        }
    }
}

fn rasterize_icon(icon: &NSImage) -> Option<Image> {
    const ICON_SIZE: isize = 128;
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            ptr::null_mut(),
            ICON_SIZE,
            ICON_SIZE,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )?
    };
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
    let previous = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&context));
    context.setImageInterpolation(NSImageInterpolation::High);
    icon.drawInRect_fromRect_operation_fraction(
        NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(ICON_SIZE as f64, ICON_SIZE as f64),
        ),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
        NSCompositingOperation::Copy,
        1.0,
    );
    NSGraphicsContext::setCurrentContext(previous.as_deref());
    let properties = NSDictionary::<NSBitmapImageRepPropertyKey, AnyObject>::new();
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)?
    };
    Some(Image::from_bytes(ImageFormat::Png, png.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finder_has_native_picker_metadata_and_an_icon() {
        let finder = metadata(Path::new("/System/Library/CoreServices/Finder.app")).unwrap();

        assert_eq!(finder.name, "Finder");
        assert_eq!(finder.bundle_id.as_deref(), Some("com.apple.finder"));
        assert!(finder.icon.is_some());
    }

    #[test]
    fn linked_apps_are_found_but_linked_folders_are_not_searched() {
        let base = std::env::temp_dir().join(format!("hello-linked-apps-{}", std::process::id()));
        let root = base.join("root");
        let elsewhere = base.join("elsewhere");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(elsewhere.join("Browser.app/Contents")).unwrap();
        fs::create_dir_all(elsewhere.join("Folder/Hidden.app")).unwrap();
        fs::create_dir_all(&root.join("Real.app")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("Browser.app"), &root.join("Browser.app"))
            .unwrap();
        std::os::unix::fs::symlink(elsewhere.join("Folder"), &root.join("Folder")).unwrap();

        let mut found = Vec::new();
        collect_applications(&root, &mut found, &mut HashSet::new());
        let mut names: Vec<_> = found
            .iter()
            .filter_map(|path| path.file_name()?.to_str().map(str::to_owned))
            .collect();
        names.sort();

        // Only this test's own folder is removed.
        fs::remove_dir_all(&base).unwrap();
        assert_eq!(names, ["Browser.app", "Real.app"]);
    }
}
