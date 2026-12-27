//! A UIKit alert over the game, for an error its own screens can't show.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, class, msg_send};
use objc2_foundation::NSString;
use std::cell::RefCell;

thread_local! {
    /// The alert, once shown.
    static ALERT: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

/// `horizon_client::entry::Notice`: puts the alert up the first time, and says whether it still is.
pub fn show(title: &str, message: &str, button: &str) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    ALERT.with_borrow_mut(|alert| {
        if alert.is_none() {
            *alert = present(title, message, button);
        }
        alert.as_ref().is_some_and(|alert| {
            // SAFETY: a `UIViewController` property, read on the main thread.
            let presenter: Option<Retained<AnyObject>> =
                unsafe { msg_send![&**alert, presentingViewController] };
            presenter.is_some()
        })
    })
}

/// An alert over the front window, or none without a window to show it in.
fn present(title: &str, message: &str, button: &str) -> Option<Retained<AnyObject>> {
    let [title, message, button] = [title, message, button].map(NSString::from_str);
    // SAFETY: UIKit calls with the documented argument and return types, on the main thread
    // (`show`). An action without a handler only closes the alert.
    unsafe {
        let app: Option<Retained<AnyObject>> = msg_send![class!(UIApplication), sharedApplication];
        let window: Option<Retained<AnyObject>> = msg_send![&*app?, keyWindow];
        let root: Option<Retained<AnyObject>> = msg_send![&*window?, rootViewController];
        let root = root?;
        // UIAlertControllerStyleAlert, UIAlertActionStyleDefault.
        let alert: Retained<AnyObject> = msg_send![
            class!(UIAlertController),
            alertControllerWithTitle: &*title,
            message: &*message,
            preferredStyle: 1isize,
        ];
        let action: Retained<AnyObject> = msg_send![
            class!(UIAlertAction),
            actionWithTitle: &*button,
            style: 0isize,
            handler: std::ptr::null_mut::<AnyObject>(),
        ];
        let () = msg_send![&*alert, addAction: &*action];
        let () = msg_send![
            &*root,
            presentViewController: &*alert,
            animated: false,
            completion: std::ptr::null_mut::<AnyObject>(),
        ];
        Some(alert)
    }
}
