use crate::{
    capture::Target,
    picker,
    session::{Session, State},
};
use dispatch2::DispatchQueue;
use objc2::{
    DefinedClass, MainThreadOnly, define_class,
    rc::Retained,
    runtime::{AnyObject, Sel},
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{NSObject, NSPoint, NSString, ns_string};
use std::cell::{OnceCell, RefCell};

struct Menu {
    _item: Retained<NSStatusItem>,
    popup: Retained<NSMenu>,
    status: Retained<NSMenuItem>,
    status_separator: Retained<NSMenuItem>,
    start: Retained<NSMenuItem>,
    pause: Retained<NSMenuItem>,
    stop: Retained<NSMenuItem>,
}

#[derive(Default)]
pub(super) struct MenuState {
    menu: OnceCell<Menu>,
    state: RefCell<State>,
}

thread_local! {
    pub(super) static APP: OnceCell<Retained<Controller>> = const { OnceCell::new() };
}

define_class!(
    #[unsafe(super = NSObject)]
    #[name = "AppSnapperController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = MenuState]
    pub(super) struct Controller;

    impl Controller {
        #[unsafe(method(openMenu:))]
        fn open_menu(&self, button: &NSStatusBarButton) {
            let Some(window) = button.window() else { return };
            let Some(screen) = window.screen() else { return };
            let icon = window.convertRectToScreen(button.convertRect_toView(button.bounds(), None));
            let visible = screen.visibleFrame();
            let bar_bottom = icon.origin.y.min(visible.origin.y + visible.size.height);
            let popup_top_inset = 5.0;
            let notch_clearance = if screen.safeAreaInsets().top > 0.0 { 1.0 } else { 0.0 };
            let anchor = NSPoint::new(icon.origin.x, bar_bottom - popup_top_inset - notch_clearance);
            let menu = &self.ivars().menu.get().unwrap().popup;
            button.highlight(true);
            menu.popUpMenuPositioningItem_atLocation_inView(None, anchor, None);
            button.highlight(false);
        }

        #[unsafe(method(pick:))]
        fn open_picker(&self, _: &AnyObject) {
            DispatchQueue::main().exec_async(|| with_app(Controller::pick_window));
        }

        #[unsafe(method(start:))]
        fn start(&self, _: &AnyObject) {
            let mut state = self.ivars().state.borrow_mut();
            let Some(target) = state.target.clone() else { return };
            if state.session.is_none() {
                match Session::new(&target.name) {
                    Ok(session) => state.session = Some(session),
                    Err(error) => {
                        eprintln!("Cannot create the session: {error}");
                        return;
                    }
                }
            }
            let State { session, worker, .. } = &mut *state;
            session.as_ref().unwrap().start(worker, target);
            drop(state);
            self.refresh();
        }

        #[unsafe(method(pause:))]
        fn pause(&self, _: &AnyObject) {
            self.ivars().state.borrow_mut().pause();
            self.refresh();
        }

        #[unsafe(method(stop:))]
        fn stop(&self, _: &AnyObject) {
            self.ivars().state.borrow_mut().stop();
            self.refresh();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _: &AnyObject) {
            self.ivars().state.borrow_mut().stop();
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }
    }
);

pub(super) fn with_app(f: impl FnOnce(&Controller)) {
    APP.with(|app| f(app.get().unwrap()));
}

impl Controller {
    pub(super) fn install(&self) {
        let mtm = self.mtm();
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        let button = item.button(mtm).unwrap();
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("camera.viewfinder"),
            Some(ns_string!("App Snapper")),
        )
        .unwrap();
        image.setTemplate(true);
        button.setImage(Some(&image));
        button.setToolTip(Some(ns_string!("App Snapper")));

        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let add = |title: &str, action: Option<Sel>| unsafe {
            let item = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(title),
                action,
                ns_string!(""),
            );
            if action.is_some() {
                item.setTarget(Some(self));
            }
            item
        };
        let status = add("No window selected", None);
        status.setEnabled(false);
        let status_separator = NSMenuItem::separatorItem(mtm);
        menu.addItem(&status_separator);
        add("Pick window…", Some(sel!(pick:)));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let start = add("Start", Some(sel!(start:)));
        let pause = add("Pause", Some(sel!(pause:)));
        let stop = add("Stop", Some(sel!(stop:)));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add("Quit", Some(sel!(quit:)));
        self.ivars()
            .menu
            .set(Menu {
                _item: item,
                popup: menu,
                status,
                status_separator,
                start,
                pause,
                stop,
            })
            .ok()
            .unwrap();
        unsafe {
            button.setTarget(Some(self));
            button.setAction(Some(sel!(openMenu:)));
        }
        button.sendActionOn(NSEventMask::LeftMouseDown);
        self.refresh();
    }

    fn pick_window(&self) {
        let Some((window, pid)) = picker::pick_window(self.mtm()) else {
            return;
        };
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
            return;
        };
        let Some(name) = app
            .bundleURL()
            .and_then(|url| url.URLByDeletingPathExtension())
            .and_then(|url| url.lastPathComponent())
            .or_else(|| app.localizedName())
        else {
            return;
        };
        let mut state = self.ivars().state.borrow_mut();
        state.stop();
        state.target = Some(Target {
            window,
            pid,
            name: name.to_string(),
        });
        drop(state);
        self.refresh();
    }

    pub(super) fn refresh(&self) {
        let state = self.ivars().state.borrow();
        let menu = self.ivars().menu.get().unwrap();
        let running = state.worker.is_running();
        let title = match (&state.target, &state.session) {
            (Some(t), Some(s)) => Some(format!(
                "{} {} · {} shots",
                if running { "Capturing" } else { "Paused" },
                t.name,
                s.progress.lock().unwrap().shots
            )),
            (Some(_), None) => None,
            _ => Some("No window selected".into()),
        };
        menu.status.setHidden(title.is_none());
        menu.status_separator.setHidden(title.is_none());
        if let Some(title) = title {
            menu.status.setTitle(&NSString::from_str(&title));
        }
        menu.start.setEnabled(state.target.is_some() && !running);
        menu.pause.setEnabled(running);
        menu.stop.setEnabled(state.session.is_some());
    }
}
