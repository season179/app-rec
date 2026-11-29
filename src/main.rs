mod capture;
mod menu;
mod picker;
mod session;
mod webp;

use menu::{APP, Controller, MenuState};
use objc2::{MainThreadOnly, msg_send, rc::Retained};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::MainThreadMarker;

fn main() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let this = Controller::alloc(mtm).set_ivars(MenuState::default());
    let controller: Retained<Controller> = unsafe { msg_send![super(this), init] };
    controller.install();
    APP.with(|app| app.set(controller).ok().unwrap());
    app.run();
}
