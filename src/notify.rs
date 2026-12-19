use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::model::format_bytes;

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, ProtocolObject};
    use objc2::{AnyThread, MainThreadMarker, define_class, msg_send};
    use objc2_app_kit::{NSApplication, NSRequestUserAttentionType};
    use objc2_foundation::{NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };

    const SCAN_COMPLETE_ID: &str = "dev.sweeper.desktop.scan-complete";

    struct ReopenTarget {
        flag: Arc<AtomicBool>,
        waker: cpui::Waker,
    }

    static REOPEN_TARGET: Mutex<Option<ReopenTarget>> = Mutex::new(None);
    static DELEGATE: OnceLock<Retained<SweeperNotificationDelegate>> = OnceLock::new();

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "SweeperNotificationDelegate"]
        struct SweeperNotificationDelegate;

        unsafe impl NSObjectProtocol for SweeperNotificationDelegate {}

        unsafe impl UNUserNotificationCenterDelegate for SweeperNotificationDelegate {
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                completion_handler: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                let options = UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound;
                completion_handler.call((options,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive_response(
                &self,
                _center: &UNUserNotificationCenter,
                _response: &UNNotificationResponse,
                completion_handler: &block2::DynBlock<dyn Fn()>,
            ) {
                if let Some(mtm) = MainThreadMarker::new() {
                    let app = NSApplication::sharedApplication(mtm);
                    #[allow(deprecated)]
                    app.activateIgnoringOtherApps(true);
                }
                if let Ok(guard) = REOPEN_TARGET.lock()
                    && let Some(target) = guard.as_ref()
                {
                    target.flag.store(true, Ordering::Release);
                    target.waker.wake();
                }
                completion_handler.call(());
            }
        }
    );

    impl SweeperNotificationDelegate {
        fn new() -> Retained<Self> {
            unsafe { msg_send![Self::alloc(), init] }
        }
    }

    fn has_app_bundle() -> bool {
        let bundle = NSBundle::mainBundle();
        let has_id = bundle
            .bundleIdentifier()
            .is_some_and(|id| !id.to_string().is_empty());
        let is_app_dir = bundle.bundlePath().to_string().ends_with(".app");
        has_id && is_app_dir
    }

    fn set_reopen_target(flag: Arc<AtomicBool>, waker: cpui::Waker) {
        if let Ok(mut guard) = REOPEN_TARGET.lock() {
            *guard = Some(ReopenTarget { flag, waker });
        }
    }

    fn ensure_delegate() -> Option<Retained<UNUserNotificationCenter>> {
        if !has_app_bundle() {
            return None;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let delegate = DELEGATE.get_or_init(SweeperNotificationDelegate::new);
        let proto = ProtocolObject::from_ref(&**delegate);
        center.setDelegate(Some(proto));
        Some(center)
    }

    pub(super) fn prepare(reopen_requested: Arc<AtomicBool>, waker: cpui::Waker) {
        set_reopen_target(reopen_requested, waker);
        let _ = ensure_delegate();
    }

    pub(super) fn activate_app() {
        if let Some(mtm) = MainThreadMarker::new() {
            let app = NSApplication::sharedApplication(mtm);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }
    }

    pub(super) fn request_dock_attention() {
        if let Some(mtm) = MainThreadMarker::new() {
            let app = NSApplication::sharedApplication(mtm);
            app.requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
        }
    }

    pub(super) fn deliver(
        title: &'static str,
        subtitle: &'static str,
        body: String,
        reopen_requested: Arc<AtomicBool>,
        waker: cpui::Waker,
    ) {
        set_reopen_target(reopen_requested, waker.clone());
        let Some(center) = ensure_delegate() else {
            // Running as a bare CLI binary (e.g. `cargo run`) without a `.app` bundle:
            // UNUserNotificationCenter requires a bundle identifier, and `osascript`
            // would attribute the notification to Script Editor. Request Dock attention instead.
            request_dock_attention();
            return;
        };

        let options = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound;
        let auth_handler = RcBlock::new(move |granted: Bool, _err: *mut NSError| {
            if !granted.as_bool() {
                // Fall back to waking the main loop so Dock attention can be requested on main thread.
                waker.wake();
                return;
            }
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(title));
            content.setSubtitle(&NSString::from_str(subtitle));
            content.setBody(&NSString::from_str(&body));
            content.setSound(Some(&UNNotificationSound::defaultSound()));

            let id = NSString::from_str(SCAN_COMPLETE_ID);
            let request =
                UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
            let center = UNUserNotificationCenter::currentNotificationCenter();
            center.addNotificationRequest_withCompletionHandler(&request, None);
        });
        center.requestAuthorizationWithOptions_completionHandler(options, &auth_handler);
    }
}

pub(crate) fn prepare(reopen_requested: Arc<AtomicBool>, waker: cpui::Waker) {
    #[cfg(target_os = "macos")]
    macos::prepare(reopen_requested, waker);

    #[cfg(not(target_os = "macos"))]
    let _ = (reopen_requested, waker);
}

pub(crate) fn activate_app() {
    #[cfg(target_os = "macos")]
    macos::activate_app();
}

pub(crate) fn scan_complete(
    is_en: bool,
    candidates: usize,
    bytes: u64,
    reopen_requested: Arc<AtomicBool>,
    waker: cpui::Waker,
) {
    let (title, subtitle, body) = format_scan_notification(is_en, candidates, bytes);

    #[cfg(target_os = "macos")]
    macos::deliver(title, subtitle, body, reopen_requested, waker);

    #[cfg(not(target_os = "macos"))]
    let _ = (title, subtitle, body, reopen_requested, waker);
}

fn format_scan_notification(
    is_en: bool,
    candidates: usize,
    bytes: u64,
) -> (&'static str, &'static str, String) {
    let title = "Sweeper";
    if is_en {
        let subtitle = "Scan Complete";
        let body = if candidates > 0 {
            let item_word = if candidates == 1 { "item" } else { "items" };
            format!(
                "Found {candidates} {item_word} ({}). Click to open Sweeper and review.",
                format_bytes(bytes)
            )
        } else {
            "No cleanable items were found. Click to return to Sweeper.".to_string()
        };
        (title, subtitle, body)
    } else {
        let subtitle = "扫描完成";
        let body = if candidates > 0 {
            format!(
                "已发现 {candidates} 项可清理文件（共 {}），点击打开主页面清理。",
                format_bytes(bytes)
            )
        } else {
            "扫描已完成，未发现可清理的候选文件。".to_string()
        };
        (title, subtitle, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bilingual_scan_messages() {
        let (title, subtitle, body) = format_scan_notification(false, 12, 1024 * 1024 * 500);
        assert_eq!(title, "Sweeper");
        assert_eq!(subtitle, "扫描完成");
        assert!(body.contains("12 项"));
        assert!(body.contains("点击打开主页面清理"));

        let (_, en_sub, en_body) = format_scan_notification(true, 1, 2048);
        assert_eq!(en_sub, "Scan Complete");
        assert!(en_body.contains("1 item"));

        let (_, _, empty_body) = format_scan_notification(false, 0, 0);
        assert!(empty_body.contains("未发现"));
    }
}
