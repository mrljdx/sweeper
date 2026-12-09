use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::{NSBundle, NSData, ns_string};

/// AppKit resolves a packaged icon from Info.plist. A standalone GUI needs its own.
pub(crate) fn install() {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    if NSBundle::mainBundle()
        .objectForInfoDictionaryKey(ns_string!("CFBundleIconFile"))
        .is_some()
    {
        return;
    }
    let data = NSData::with_bytes(include_bytes!("../assets/macos/Sweeper-128.png"));
    if let Some(icon) = NSImage::initWithData(NSImage::alloc(), &data) {
        let app = NSApplication::sharedApplication(main);
        // AppKit retains the non-null image. Both the receiver and call are on the main thread.
        unsafe { app.setApplicationIconImage(Some(&icon)) };
    }
}
