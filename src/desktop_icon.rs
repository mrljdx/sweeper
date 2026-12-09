use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::NSData;

/// The unbundled GUI launched by Cargo has no Info.plist for the Dock to consult.
pub(crate) fn install() {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(include_bytes!("../assets/macos/Sweeper.icns"));
    if let Some(icon) = NSImage::initWithData(NSImage::alloc(), &data) {
        let app = NSApplication::sharedApplication(main);
        // AppKit retains the non-null image. Both the receiver and call are on the main thread.
        unsafe { app.setApplicationIconImage(Some(&icon)) };
    }
}
