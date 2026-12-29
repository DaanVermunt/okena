//! Dictation into the message box, by the system's own: macOS types what it
//! hears into whatever has the keyboard, as its Edit menu item does. It shows
//! its own microphone, asks to be turned on when it is off, and needs no
//! permission from Okena.

use gpui::{App, Window};

/// Whether this system has a dictation an app can start.
pub const AVAILABLE: bool = cfg!(target_os = "macos");

/// Start dictating into the box that was just focused.
pub fn start(window: &Window) {
    // The system looks for a text box as it starts, and there is one only once
    // the frame with the new focus is drawn. The second callback is after it
    // whichever side of the drawing callbacks run on.
    window.on_next_frame(|window, _| {
        window.on_next_frame(|_, cx: &mut App| {
            // On its own turn of the main thread: it asks the box for its text
            // at once, which must not happen inside an update.
            cx.spawn(async |_| system_start()).detach();
        });
    });
}

#[cfg(target_os = "macos")]
fn system_start() {
    use objc2::runtime::{AnyObject, NSObjectProtocol as _};
    use objc2::{MainThreadMarker, msg_send, sel};
    use objc2_app_kit::NSApplication;

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main_thread);
    if !app.respondsToSelector(sel!(startDictation:)) {
        log::warn!("This macOS has no dictation to start");
        return;
    }
    // SAFETY: on the main thread, and an action method: one sender, which may
    // be nil, and nothing returned.
    let _: () = unsafe { msg_send![&*app, startDictation: None::<&AnyObject>] };
}

#[cfg(not(target_os = "macos"))]
fn system_start() {}
