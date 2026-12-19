use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSBundle, NSDictionary, NSHomeDirectory, NSString, NSTemporaryDirectory};

/// Main-bundle metadata extracted from `Info.plist`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BundleInfo {
    pub identifier: Option<String>,
    pub short_version: Option<String>,
    pub build: Option<String>,
}

/// Reads bundle identifier, short version, and build number from `NSBundle.mainBundle`.
#[must_use]
pub fn main_bundle() -> BundleInfo {
    let main = NSBundle::mainBundle();
    let info: Option<Retained<NSDictionary<NSString, AnyObject>>> = main.infoDictionary();
    let get = |key: &str| {
        info.as_ref()?
            .objectForKey(&NSString::from_str(key))?
            .downcast::<NSString>()
            .ok()
            .map(|s| s.to_string())
    };
    BundleInfo {
        identifier: main.bundleIdentifier().map(|id| id.to_string()),
        short_version: get("CFBundleShortVersionString"),
        build: get("CFBundleVersion"),
    }
}

/// Returns the user's home directory from `NSHomeDirectory()`.
#[must_use]
pub fn home_directory() -> PathBuf {
    PathBuf::from(NSHomeDirectory().to_string())
}

/// Returns the per-user temporary directory from `NSTemporaryDirectory()`.
#[must_use]
pub fn temp_directory() -> PathBuf {
    PathBuf::from(NSTemporaryDirectory().to_string())
}
