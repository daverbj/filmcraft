//! Files the operating system asks the app to open: a project or media double-clicked in Finder,
//! dropped on the Dock icon, or chosen with Open With.
//!
//! On macOS a bundled app gets these as an Apple event, not as command-line arguments. AppKit hands
//! them to the application delegate's `application:openURLs:`; with no delegate it shows "cannot open
//! files in the … format". Winit registers no delegate and leaves that to the app, so [`watch`] sets
//! one when AppKit announces it is about to finish launching, which is before AppKit sends the files
//! a double-click launched the app with (later opens reach the same delegate). The paths queue here
//! until the app takes them ([`take`]), and [`set_wake`] lets it ask for a frame when some arrive.
//!
//! Elsewhere files arrive as command-line arguments, so [`watch`] does nothing and [`take`] is empty.
//!
//! `crates/platform` is the only crate allowed `unsafe` (ADR 0001): declaring an Objective-C class
//! and observing a notification are `unsafe` bindings.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};

type Wake = Box<dyn Fn() + Send + Sync>;

static QUEUE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static WAKE: OnceLock<Wake> = OnceLock::new();

/// The files asked for since the last call, in order.
pub fn take() -> Vec<PathBuf> {
    std::mem::take(&mut *QUEUE.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Called (from any thread) whenever files arrive, so the app can draw a frame and take them.
pub fn set_wake(wake: impl Fn() + Send + Sync + 'static) {
    let _ = WAKE.set(Box::new(wake));
}

fn arrived(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    log::info!("asked to open {} file(s)", paths.len());
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner).extend(paths);
    if let Some(wake) = WAKE.get() {
        wake();
    }
}

/// Start receiving files to open. Call on the main thread before the event loop runs (after it is
/// created is fine: AppKit announces it will finish launching only once it runs).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn watch() {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSApplication, NSApplicationWillFinishLaunchingNotification};
    use objc2_foundation::{NSNotification, NSNotificationCenter};

    if MainThreadMarker::new().is_none() {
        log::warn!("open-file handling must be set up on the main thread");
        return;
    }
    let block = RcBlock::new(|_note: NonNull<NSNotification>| {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let app = NSApplication::sharedApplication(mtm);
        if let Some(existing) = app.delegate() {
            // the windowing library's delegate (quit and launch events): teach it to take files too
            delegate::add_open_urls(&existing);
            return;
        }
        let delegate = delegate::OpenDelegate::new(mtm);
        app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // NSApplication keeps its delegate weakly: keep it for the life of the app
        std::mem::forget(delegate);
    });
    let center = NSNotificationCenter::defaultCenter();
    // SAFETY: the name is AppKit's constant notification name, read once; the block only touches
    // main-thread state after checking it runs on the main thread (AppKit posts this notification
    // there), and the observer token is kept for the life of the app.
    let token = unsafe { center.addObserverForName_object_queue_usingBlock(Some(NSApplicationWillFinishLaunchingNotification), None, None, &block) };
    std::mem::forget(token);
}

#[cfg(not(target_os = "macos"))]
pub fn watch() {}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod delegate {
    use std::path::PathBuf;

    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{NSApplication, NSApplicationDelegate};
    use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSURL};

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and the class keeps no state of its own.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ZorgDramaStudioOpenDocuments"]
        pub(super) struct OpenDelegate;

        unsafe impl NSObjectProtocol for OpenDelegate {}

        unsafe impl NSApplicationDelegate for OpenDelegate {
            #[unsafe(method(application:openURLs:))]
            fn application_open_urls(&self, _application: &NSApplication, urls: &NSArray<NSURL>) {
                let paths: Vec<PathBuf> = urls.iter().filter_map(|u| u.path()).map(|p| PathBuf::from(p.to_string())).collect();
                super::arrived(paths);
            }
        }
    );

    /// `application:openURLs:` for a delegate of another class that has none: AppKit asks the
    /// delegate it has, so the method is added to that delegate's class.
    pub(super) fn add_open_urls(existing: &objc2::runtime::ProtocolObject<dyn NSApplicationDelegate>) {
        use objc2::runtime::{AnyClass, AnyObject, Imp, NSObjectProtocol as _, Sel};
        use objc2::sel;

        extern "C-unwind" fn open_urls(_this: &AnyObject, _cmd: Sel, _app: &AnyObject, urls: &NSArray<NSURL>) {
            let paths: Vec<PathBuf> = urls.iter().filter_map(|u| u.path()).map(|p| PathBuf::from(p.to_string())).collect();
            super::arrived(paths);
        }

        let selector = sel!(application:openURLs:);
        if existing.respondsToSelector(selector) {
            log::info!("the app delegate already opens files");
            return;
        }
        let object: &AnyObject = existing.as_ref();
        let class: *const AnyClass = object.class();
        // SAFETY: the function matches the selector's signature `v@:@@` (self, _cmd, the application,
        // an NSArray of NSURL; no return value), objects that stay valid for the call; adding a method
        // the class does not have changes no existing behaviour.
        let added = unsafe {
            let imp: Imp = std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, &AnyObject, &NSArray<NSURL>), Imp>(open_urls);
            objc2::ffi::class_addMethod(class.cast_mut(), selector, imp, c"v@:@@".as_ptr())
        };
        if added.as_bool() {
            log::info!("files opened from Finder go to the editor");
        } else {
            log::warn!("could not add file opening to the app delegate");
        }
    }

    impl OpenDelegate {
        pub(super) fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(());
            // SAFETY: `init` is NSObject's designated initializer, called once on a fresh instance.
            unsafe { msg_send![super(this), init] }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrived_files_are_taken_once_in_order() {
        arrived(vec![PathBuf::from("/a/Show.fcproj"), PathBuf::from("/a/clip.mov")]);
        arrived(Vec::new());
        assert_eq!(take(), [PathBuf::from("/a/Show.fcproj"), PathBuf::from("/a/clip.mov")]);
        assert!(take().is_empty(), "each file is handed over once");
    }
}
