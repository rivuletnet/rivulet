//! macOS applications: the bundle a program belongs to, and the app a service
//! of the system does its work for.
use super::super::App;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

/// The app the program at `path` belongs to. `responsible` finds the program
/// the system started a service of its own for.
pub(super) fn app(path: &Path, responsible: impl FnOnce() -> Option<PathBuf>) -> App {
    let bundle = |path: &Path| bundles().bundle(&outermost_bundle(path)?);
    // Only an app is served: a tool started in a terminal is not the terminal's.
    let served = system_service(path)
        .then(responsible)
        .flatten()
        .and_then(|by| Some((bundle(&by)?, by)));
    let (bundle, serves) = match served {
        Some((bundle, by)) => (Some(bundle), by.into_os_string().into_string().ok()),
        None => (bundle(path), None),
    };
    App {
        bundle_name: bundle
            .as_ref()
            .and_then(|b| b.name.as_deref())
            .map(str::to_owned),
        bundle: bundle.map(|b| b.identifier.to_string()),
        serves,
    }
}

/// The name the platform shows for the app with bundle identifier `id`,
/// when a process of it was seen since the memory last started over.
pub(crate) fn app_name(id: &str) -> Option<String> {
    bundles().name(id)
}

/// Whether `path` is a service the system runs on behalf of apps, such as the
/// one that loads the pages of Safari and of every other user of WebKit.
fn system_service(path: &Path) -> bool {
    path.starts_with("/System")
        && outermost_bundle(path).is_none()
        && path.components().any(|c| c.as_os_str() == "XPCServices")
}

/// What an application bundle says of itself.
#[derive(Clone)]
struct Bundle {
    identifier: Arc<str>,
    /// The name the system shows for it.
    name: Option<Arc<str>>,
}

/// The outermost `.app` directory containing `path`, so that helpers inside
/// an app (Chrome's, Electron's) belong to it.
fn outermost_bundle(path: &Path) -> Option<PathBuf> {
    let mut root = PathBuf::new();
    for component in path.components() {
        root.push(component);
        if matches!(component, std::path::Component::Normal(name)
            if name.as_encoded_bytes().ends_with(b".app"))
        {
            return Some(root);
        }
    }
    None
}

/// Bundles by bundle directory, read once each, and the names of the
/// identifiers read.
#[derive(Default)]
struct Bundles(Mutex<BundleMemo>);

#[derive(Default)]
struct BundleMemo {
    roots: HashMap<PathBuf, Option<Bundle>>,
    names: HashMap<Arc<str>, Arc<str>>,
}

fn bundles() -> &'static Bundles {
    static BUNDLES: OnceLock<Bundles> = OnceLock::new();
    BUNDLES.get_or_init(Bundles::default)
}

impl Bundles {
    /// Bundles remembered; past this the memory starts over.
    const LIMIT: usize = 256;
    /// Larger `Info.plist` files are not read.
    const INFO_LIMIT: u64 = 1 << 20;

    #[cfg(test)]
    fn identifier(&self, root: &Path) -> Option<String> {
        self.bundle(root).map(|b| b.identifier.to_string())
    }

    fn bundle(&self, root: &Path) -> Option<Bundle> {
        if let Some(known) = self.0.lock().unwrap().roots.get(root) {
            return known.clone();
        }
        let info = root.join("Contents/Info.plist");
        let read = std::fs::metadata(&info)
            .ok()
            .filter(|meta| meta.len() <= Self::INFO_LIMIT)
            .and_then(|_| std::fs::read(&info).ok());
        let found = read
            .as_deref()
            .and_then(bundle_info)
            .map(|(identifier, name)| Bundle {
                identifier: identifier.into(),
                name: name.map(Into::into),
            });
        let mut memo = self.0.lock().unwrap();
        if memo.roots.len() >= Self::LIMIT {
            *memo = BundleMemo::default();
        }
        memo.roots.insert(root.to_owned(), found.clone());
        if let Some(Bundle {
            identifier,
            name: Some(name),
        }) = &found
        {
            memo.names.insert(identifier.clone(), name.clone());
        }
        found
    }

    fn name(&self, id: &str) -> Option<String> {
        self.0.lock().unwrap().names.get(id).map(|n| n.to_string())
    }
}

/// The identifier in a bundle's `Info.plist`, XML or binary.
#[cfg(test)]
fn bundle_identifier(info: &[u8]) -> Option<String> {
    bundle_info(info).map(|(identifier, _)| identifier)
}

/// A bundle's identifier from its `Info.plist`, and the name the system
/// shows for it: `CFBundleDisplayName`, else `CFBundleName`.
fn bundle_info(info: &[u8]) -> Option<(String, Option<String>)> {
    use core_foundation::{
        base::{CFType, TCFType},
        data::CFData,
        dictionary::CFDictionary,
        propertylist::{self, CFPropertyList},
        string::CFString,
    };
    let (list, _) = propertylist::create_with_data(
        CFData::from_buffer(info),
        propertylist::kCFPropertyListImmutable,
    )
    .ok()?;
    // SAFETY: CFPropertyListCreateWithData returned a new, non-null object we own.
    let list = unsafe { CFPropertyList::wrap_under_create_rule(list) };
    let dictionary: CFDictionary = list.downcast_into()?;
    let string = |key: &'static str| {
        let key = CFString::from_static_string(key);
        let value = dictionary.find(key.as_concrete_TypeRef().cast())?;
        // SAFETY: The dictionary keeps the value alive; the get rule retains it.
        let value = unsafe { CFType::wrap_under_get_rule((*value).cast()) };
        value
            .downcast::<CFString>()
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty())
    };
    let identifier = string("CFBundleIdentifier")?;
    let name = string("CFBundleDisplayName").or_else(|| string("CFBundleName"));
    Some((identifier, name))
}

#[cfg(test)]
mod tests {
    use super::super::super::{Executable, identity};
    use super::*;
    use rivulet_route::ProcessIdentity;

    fn identified(path: &Path, by: Option<&str>) -> ProcessIdentity {
        identity(Executable {
            pid: 7,
            uid: Some(501),
            path: path.into(),
            app: app(path, || by.map(Into::into)),
        })
        .unwrap()
    }

    #[test]
    fn helpers_belong_to_the_outermost_app() {
        let helper = "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Versions/1/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper";
        assert_eq!(
            outermost_bundle(helper.as_ref()),
            Some("/Applications/Google Chrome.app".into())
        );
        assert_eq!(outermost_bundle("/usr/bin/curl".as_ref()), None);
        assert_eq!(
            outermost_bundle("/opt/not.application/bin/x".as_ref()),
            None
        );
    }

    #[test]
    fn tells_the_systems_services_from_programs() {
        let webkit = "System/Library/Frameworks/WebKit.framework/Versions/A/XPCServices/com.apple.WebKit.Networking.xpc/Contents/MacOS/com.apple.WebKit.Networking";
        assert!(system_service(format!("/{webkit}").as_ref()));
        assert!(system_service(
            format!("/System/Volumes/Preboot/Cryptexes/Incoming/OS/{webkit}").as_ref()
        ));
        for own in [
            "/usr/bin/curl",
            "/usr/libexec/nsurlsessiond",
            "/System/Library/CoreServices/Finder.app/Contents/XPCServices/A.xpc/Contents/MacOS/A",
            "/Applications/Example.app/Contents/XPCServices/B.xpc/Contents/MacOS/B",
            "/private/var/run/simulator/System/Library/PrivateFrameworks/C.framework/XPCServices/C.xpc/C",
        ] {
            assert!(!system_service(own.as_ref()), "{own}");
        }
    }

    #[test]
    fn a_service_belongs_to_the_app_it_serves() {
        let webkit = "/System/Library/Frameworks/WebKit.framework/Versions/A/XPCServices/com.apple.WebKit.Networking.xpc/Contents/MacOS/com.apple.WebKit.Networking";
        let serving = |by| identified(webkit.as_ref(), by);
        let finder = "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder";
        let found = serving(Some(finder));
        assert_eq!(found.app(), Some("com.apple.finder"));
        assert_eq!(found.serves.as_deref(), Some(finder));
        assert_eq!(found.name.as_deref(), Some("com.apple.WebKit.Networking"));
        assert_eq!(found.path.as_deref(), Some(webkit));
        // Nobody, or a program that is no app: the service stands for itself.
        for by in [None, Some("/usr/bin/curl")] {
            let found = serving(by);
            assert_eq!(found.app(), Some("com.apple.WebKit.Networking"));
            assert_eq!((found.bundle, found.serves), (None, None));
        }
    }

    #[test]
    fn reads_bundle_identifiers() {
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Example</string>
<key>CFBundleIdentifier</key><string>org.example.App</string>
</dict></plist>"#;
        assert_eq!(bundle_identifier(xml).as_deref(), Some("org.example.App"));
        // The name shown: the display name, else the bundle name.
        assert_eq!(bundle_info(xml).unwrap().1.as_deref(), Some("Example"));
        let displayed = br#"<plist version="1.0"><dict>
<key>CFBundleName</key><string>Python</string>
<key>CFBundleDisplayName</key><string>Python Launcher</string>
<key>CFBundleIdentifier</key><string>com.apple.python3</string>
</dict></plist>"#;
        assert_eq!(
            bundle_info(displayed),
            Some((
                "com.apple.python3".to_owned(),
                Some("Python Launcher".to_owned())
            ))
        );
        assert_eq!(bundle_identifier(b"not a plist"), None);
        assert_eq!(
            bundle_identifier(br#"<plist version="1.0"><array/></plist>"#),
            None
        );
        // System apps ship binary property lists.
        let finder = std::path::Path::new("/System/Library/CoreServices/Finder.app");
        assert_eq!(
            bundles().identifier(finder).as_deref(),
            Some("com.apple.finder")
        );
        let path = finder.join("Contents/MacOS/Finder");
        let found = identified(&path, None);
        assert_eq!(found.app(), Some("com.apple.finder"));
        assert_eq!(found.bundle_name.as_deref(), Some("Finder"));
        assert_eq!(app_name("com.apple.finder").as_deref(), Some("Finder"));
        assert_eq!((found.pid, found.uid), (Some(7), Some(501)));
        assert_eq!(found.path.as_deref(), path.to_str());
    }
}
